//! Handlers for the smaller protocols.

use std::{sync::Arc, time::Duration};

use smithay::{
    backend::{input::InputEvent, renderer::element::RenderElementStates},
    desktop::{
        PopupKind, PopupManager, layer_map_for_output,
        utils::{OutputPresentationFeedback, surface_presentation_feedback_flags_from_states},
    },
    input::{Seat, keyboard::LedState, pointer::PointerHandle},
    reexports::{
        calloop::Interest,
        wayland_server::{Client, Resource, protocol::wl_surface::WlSurface},
    },
    utils::{Logical, Point, Rectangle},
    wayland::{
        compositor::{
            BufferAssignment, CompositorHandler, SurfaceAttributes, add_blocker,
            add_pre_commit_hook, with_states,
        },
        dmabuf::get_dmabuf,
        drm_syncobj::{DrmSyncobjCachedState, DrmSyncobjHandler, DrmSyncobjState},
        idle_inhibit::IdleInhibitHandler,
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
        input_method::{InputMethodHandler, PopupSurface},
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor,
        },
        pointer_constraints::{PointerConstraintsHandler, with_pointer_constraint},
        security_context::{
            SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
        },
        selection::{ext_data_control, wlr_data_control},
        virtual_keyboard::{
            VirtualKeyboardBackend, VirtualKeyboardHandler, VirtualKeyboardSpecialEvent,
        },
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
    },
};
use wm_core::{Command, WindowId};

use crate::state::{ClientState, State};

/// A token older than this no longer proves what the user wants.
const ACTIVATION_WINDOW: Duration = Duration::from_secs(10);

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.push(surface);
        self.update_idle_inhibition();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle_inhibitors.retain(|s| *s != surface);
        self.update_idle_inhibition();
    }
}

impl State {
    /// A video keeps the screen on only while its window can be seen.
    pub fn update_idle_inhibition(&mut self) {
        self.idle_inhibitors.retain(|s| s.is_alive());
        let shown = |surface: &WlSurface| {
            let window = self.window_id(surface).and_then(|id| self.windows.get(&id));
            window.map_or(self.layer_for(surface).is_some(), |w| w.visible)
        };
        let inhibited = !self.lock.is_active() && self.idle_inhibitors.iter().any(shown);
        self.idle_notifier.set_is_inhibited(inhibited);
    }

    /// The user did something: they are not idle, and want to see the screen.
    pub fn activity(&mut self) {
        let seat = self.seat.clone();
        self.idle_notifier.notify_activity(&seat);
        self.power_outputs(true);
    }

    /// Goes to a window wherever it is.
    pub fn reveal(&mut self, window_id: WindowId) {
        if self.model.is_in_scratchpad(window_id) {
            return;
        }
        if let Some(workspace) = self.model.workspace_of(window_id) {
            let commands = [Command::SelectWorkspace { workspace }, Command::Focus { window_id }];
            for command in commands {
                if let Err(e) = self.apply(&command) {
                    tracing::warn!("showing a window: {e}");
                }
            }
        }
    }

    /// Waits with a commit until the GPU has finished its buffer.
    pub fn watch_buffer_readiness(&self, surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
            let (point, dmabuf) = with_states(surface, |data| {
                let point = data.cached_state.get::<DrmSyncobjCachedState>();
                let point = { point }.pending().acquire_point.clone();
                let mut attributes = data.cached_state.get::<SurfaceAttributes>();
                let dmabuf = match &attributes.pending().buffer {
                    Some(BufferAssignment::NewBuffer(buffer)) => get_dmabuf(buffer).ok().cloned(),
                    _ => None,
                };
                (point, dmabuf)
            });
            let (Some(dmabuf), Some(client)) = (dmabuf, surface.client()) else { return };
            let ready = move |state: &mut State| {
                let display = state.display_handle.clone();
                state.client_compositor_state(&client).blocker_cleared(state, &display);
                Ok(())
            };
            if let Some((blocker, source)) = point.and_then(|p| p.generate_blocker().ok()) {
                let done = ready.clone();
                if state.loop_handle.insert_source(source, move |_, _, s| done(s)).is_ok() {
                    add_blocker(surface, blocker);
                }
            } else if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ)
                && state.loop_handle.insert_source(source, move |_, _, s| ready(s)).is_ok()
            {
                add_blocker(surface, blocker);
            }
        });
    }

    /// Collects who wants to know when the frame being drawn is shown.
    pub fn presentation_feedback(
        &self,
        index: usize,
        states: &RenderElementStates,
    ) -> OutputPresentationFeedback {
        let screen = &self.screens[index];
        let output = &screen.output;
        let mut feedback = OutputPresentationFeedback::new(output);
        let flags =
            |s: &WlSurface, _: &_| surface_presentation_feedback_flags_from_states(s, None, states);
        for mapped in self.windows.values().filter(|m| m.visible && m.output == screen.id) {
            let here = |_: &WlSurface, _: &_| Some(output.clone());
            mapped.window.take_presentation_feedback(&mut feedback, here, flags);
        }
        for layer in layer_map_for_output(output).layers() {
            let here = |_: &WlSurface, _: &_| Some(output.clone());
            layer.take_presentation_feedback(&mut feedback, here, flags);
        }
        feedback
    }

    pub fn leds_changed(&mut self, leds: LedState) {
        if let Some(native) = self.backend.native() {
            native.set_leds(leds);
        }
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    /// Only a program the user is dealing with may pass focus on.
    fn token_created(&mut self, _: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let Some((serial, seat)) = data.serial else { return false };
        if Seat::from_resource(&seat).as_ref() != Some(&self.seat) {
            return false;
        }
        let keyboard = self.seat.get_keyboard().and_then(|k| k.last_enter());
        let pointer = self.seat.get_pointer().and_then(|p| p.last_enter());
        keyboard.into_iter().chain(pointer).any(|enter| serial.is_no_older_than(&enter))
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.activation_state.remove_token(&token);
        let recent = data.timestamp.elapsed() < ACTIVATION_WINDOW;
        let valid = recent && data.serial.is_some() && !self.lock.is_active();
        let Some(id) = self.window_id(&surface) else { return };
        if valid {
            self.reveal(id);
        } else if self.model.focused() != Some(id) {
            self.urgent.insert(id);
            self.sync();
        }
    }
}

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.shortcuts_inhibit_state
    }

    /// It only counts while the window has the focus, and there is a way out.
    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if pointer.current_focus().as_ref() == Some(surface) {
            self.activate_constraint();
        }
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let active =
            with_pointer_constraint(surface, pointer, |c| c.is_some_and(|c| c.is_active()));
        let origin = self.window_id(surface).and_then(|id| self.windows.get(&id));
        if let Some(origin) = origin.filter(|_| active).map(|m| m.surface_origin()) {
            let at = origin.to_f64() + location;
            if self.screen_at(at).is_some() {
                pointer.set_location(at);
            }
        }
    }
}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: PopupSurface) {
        if let Err(e) = self.popups.track_popup(PopupKind::from(surface)) {
            tracing::warn!("input method popup: {e}");
        }
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
    }

    fn popup_repositioned(&mut self, _: PopupSurface) {
        self.queue_redraw();
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        let window = self.window_id(parent).and_then(|id| self.windows.get(&id));
        window.map(|m| m.window.geometry()).unwrap_or_default()
    }
}

impl VirtualKeyboardHandler for State {
    fn process_virtual_keyboard_event(&mut self, event: InputEvent<VirtualKeyboardBackend>) {
        match event {
            // Its key codes only mean something under its own keymap.
            InputEvent::DeviceAdded { device }
            | InputEvent::Special(VirtualKeyboardSpecialEvent::KeymapChanged { device }) => {
                if let (Some(keymap), Some(keyboard)) = (device.keymap(), self.seat.get_keyboard())
                {
                    match keyboard.set_keymap_from_keymap_file(self, keymap) {
                        Ok(_) => self.foreign_keymap = true,
                        Err(e) => tracing::warn!("virtual keyboard: {e:?}"),
                    }
                }
            }
            InputEvent::Keyboard { .. } => self.process_input(event),
            _ => {}
        }
    }
}

impl SecurityContextHandler for State {
    /// Clients from this socket are sandboxed: they do not get to see the
    /// globals that reach beyond their own windows.
    fn context_created(&mut self, source: SecurityContextListenerSource, _: SecurityContext) {
        let added = self.loop_handle.insert_source(source, |stream, _, state| {
            let data = Arc::new(ClientState { sandboxed: true, ..ClientState::default() });
            if let Err(e) = state.display_handle.insert_client(stream, data) {
                tracing::warn!("rejecting sandboxed client: {e}");
            }
        });
        if let Err(e) = added {
            tracing::warn!("security context: {e}");
        }
    }
}

impl DrmSyncobjHandler for State {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.syncobj_state.as_mut()
    }
}

impl wlr_data_control::DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut wlr_data_control::DataControlState {
        &mut self.wlr_data_control_state
    }
}

impl ext_data_control::DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut ext_data_control::DataControlState {
        &mut self.ext_data_control_state
    }
}

impl ClientState {
    /// Whether a client may use globals that affect or reveal others.
    pub fn is_trusted(client: &Client) -> bool {
        client.get_data::<ClientState>().is_none_or(|data| !data.sandboxed)
    }
}

impl smithay::wayland::text_input::TextInputActivation for State {}
