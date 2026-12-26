//! Compositor state, and the glue between [`Model`] and live surfaces.

use std::{
    collections::HashMap,
    ffi::OsString,
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Child, Command as Process},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use smithay::{
    backend::{
        egl::EGLDevice,
        renderer::{
            ImportDma, damage::OutputDamageTracker, element::solid::SolidColorBuffer,
            utils::with_renderer_surface_state,
        },
    },
    desktop::{
        LayerSurface, PopupManager, Window, WindowSurfaceType, layer_map_for_output,
        space::SpaceElement,
    },
    input::{Seat, SeatState, keyboard::Keycode, pointer::MotionEvent},
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, LoopSignal, Mode as PollMode, PostAction,
            RegistrationToken,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Transform},
    wayland::{
        compositor::{CompositorClientState, CompositorState, send_surface_state, with_states},
        cursor_shape::CursorShapeManagerState,
        dmabuf::{DmabufFeedbackBuilder, DmabufState},
        fractional_scale::{FractionalScaleManagerState, with_fractional_scale},
        output::OutputManagerState,
        selection::{data_device::DataDeviceState, primary_selection::PrimarySelectionState},
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{
                SurfaceCachedState, ToplevelSurface, XdgShellState, XdgToplevelSurfaceData,
                decoration::XdgDecorationState,
            },
        },
        shm::ShmState,
        socket::ListeningSocketSource,
        viewporter::ViewporterState,
    },
};
use wm_config::RuleEffect;
use wm_core::{Command, CommandError, Direction, Model, Outcome, Rect, WindowId, WindowKind, Zoom};

use crate::{config::Settings, drag::Drag, ipc::Published, nested::Backend};

pub struct MappedWindow {
    pub window: Window,
    /// Outer rectangle including the border. Kept while hidden.
    pub rect: Rect,
    pub kind: WindowKind,
    /// Drawn inside `rect`.
    pub border_width: i32,
    /// Edges that stay put if a floating client picks its own size.
    pub anchor: Vec<Direction>,
    pub visible: bool,
    /// Persistent buffers, so damage tracking recognises unchanged borders.
    pub border: [SolidColorBuffer; 4],
}

impl MappedWindow {
    /// Where the window's visible geometry starts, inside the border.
    pub fn content(&self) -> Rect {
        self.rect.inset(self.border_width)
    }

    /// Where the surface's own origin lies. It differs from `content` when
    /// the client draws shadows outside its window geometry.
    pub fn surface_origin(&self) -> Point<i32, Logical> {
        let c = self.content();
        Point::from((c.x, c.y)) - self.window.geometry().loc
    }
}

/// A toplevel that has not attached a first buffer yet.
pub struct UnmappedWindow {
    pub window: Window,
    /// A state the client asked for before mapping.
    pub zoom: Option<Zoom>,
}

pub struct State {
    pub start: Instant,
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    loop_signal: LoopSignal,
    pub socket_name: OsString,
    pub ipc_path: PathBuf,

    pub model: Model,
    pub windows: HashMap<WindowId, MappedWindow>,
    /// Visible windows, bottom to top.
    pub stack: Vec<WindowId>,
    /// A layer surface the user clicked to type into.
    pub focused_layer: Option<LayerSurface>,
    pub unmapped: Vec<UnmappedWindow>,
    pub drag: Option<Drag>,
    /// Where the dragged tile would land.
    pub drop_preview: Option<Rect>,
    pub preview_buffer: SolidColorBuffer,
    children: Vec<Child>,

    pub backend: Backend,
    pub output: Output,
    pub damage_tracker: OutputDamageTracker,
    redraw_queued: bool,
    pub frame_timer_armed: bool,

    pub settings: Settings,
    /// The active binding mode; `None` is the normal one.
    pub mode: Option<String>,
    /// The held key whose binding is repeating.
    pub repeating: Option<(Keycode, RegistrationToken)>,
    /// Window under the pointer at the last motion, for focus-follows-mouse.
    pub hovered: Option<WindowId>,
    pub subscribers: Vec<UnixStream>,
    /// Something clients may have subscribed to has changed.
    pub events_dirty: bool,
    pub published: Published,
    /// Keys whose press triggered a binding; their release is ours too.
    pub swallowed_keys: Vec<Keycode>,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub dmabuf_state: DmabufState,
    pub seat_state: SeatState<State>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub popups: PopupManager,
    pub seat: Seat<State>,
}

impl State {
    pub fn new(
        event_loop: &EventLoop<'static, State>,
        display: Display<State>,
        mut backend: Backend,
        settings: Settings,
    ) -> Result<Self> {
        let dh = display.handle();
        let handle = event_loop.handle();

        let output = Output::new(
            "NESTED-1".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "laikawm".into(),
                model: "nested".into(),
                serial_number: "Unknown".into(),
            },
        );
        output.create_global::<State>(&dh);

        let mut dmabuf_state = DmabufState::new();
        let formats = backend.renderer().dmabuf_formats();
        let node = EGLDevice::device_for_display(backend.renderer().egl_context().display())
            .ok()
            .and_then(|device| device.try_get_render_node().ok().flatten());
        // Mesa clients need the render node from v4 feedback; with plain v3
        // they fall back to software rendering.
        let feedback = node.and_then(|node| {
            DmabufFeedbackBuilder::new(node.dev_id(), formats.clone()).build().ok()
        });
        match feedback {
            Some(feedback) => {
                dmabuf_state.create_global_with_default_feedback::<State>(&dh, &feedback);
            }
            None => {
                tracing::warn!("no render node: clients may render in software");
                dmabuf_state.create_global::<State>(&dh, formats);
            }
        }

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, "seat0");
        let kb = &settings.current.keyboard;
        let (delay, rate) = (kb.repeat_delay, kb.repeat_rate);
        if seat.add_keyboard(crate::config::xkb(kb), delay, rate).is_err() {
            tracing::warn!("no such keyboard layout: \"{}\", using the default", kb.layout);
            seat.add_keyboard(Default::default(), delay, rate)
                .map_err(|e| anyhow!("keymap: {e:?}"))?;
        }
        seat.add_pointer();

        // These globals live as long as the display; their state is not needed.
        OutputManagerState::new_with_xdg_output::<State>(&dh);
        XdgDecorationState::new::<State>(&dh);
        FractionalScaleManagerState::new::<State>(&dh);
        ViewporterState::new::<State>(&dh);
        CursorShapeManagerState::new::<State>(&dh);

        let socket = ListeningSocketSource::new_auto().context("wayland socket")?;
        let socket_name = socket.socket_name().to_os_string();
        handle
            .insert_source(socket, |stream, _, state| {
                if let Err(e) =
                    state.display_handle.insert_client(stream, Arc::new(ClientState::default()))
                {
                    tracing::warn!("rejecting client: {e}");
                }
            })
            .map_err(|e| anyhow!("wayland socket source: {e}"))?;
        handle
            .insert_source(
                Generic::new(display, Interest::READ, PollMode::Level),
                |_, display, state| {
                    // SAFETY: the display is never dropped or replaced here.
                    unsafe { display.get_mut() }.dispatch_clients(state)?;
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| anyhow!("wayland display source: {e}"))?;
        let ipc_path = crate::ipc::listen(&handle, &socket_name)?;

        let damage_tracker = OutputDamageTracker::from_output(&output);
        let mut state = Self {
            start: Instant::now(),
            loop_handle: handle,
            loop_signal: event_loop.get_signal(),
            socket_name,
            ipc_path,
            model: Model::new(Rect::new(0, 0, 1, 1), settings.current.layout),
            windows: HashMap::new(),
            stack: Vec::new(),
            focused_layer: None,
            unmapped: Vec::new(),
            drag: None,
            drop_preview: None,
            preview_buffer: SolidColorBuffer::default(),
            children: Vec::new(),
            backend,
            output,
            damage_tracker,
            redraw_queued: false,
            frame_timer_armed: false,
            settings,
            mode: None,
            repeating: None,
            hovered: None,
            subscribers: Vec::new(),
            events_dirty: true,
            published: Published::default(),
            swallowed_keys: Vec::new(),
            compositor_state: CompositorState::new_v6::<State>(&dh),
            xdg_shell_state: XdgShellState::new::<State>(&dh),
            layer_shell_state: WlrLayerShellState::new::<State>(&dh),
            shm_state: ShmState::new::<State>(&dh, []),
            dmabuf_state,
            seat_state,
            data_device_state: DataDeviceState::new::<State>(&dh),
            primary_selection_state: PrimarySelectionState::new::<State>(&dh),
            popups: PopupManager::default(),
            seat,
            display_handle: dh,
        };
        state.output_resized();
        Ok(state)
    }

    pub fn quit(&self) {
        self.loop_signal.stop();
    }

    // --- model <-> surfaces ------------------------------------------------

    /// The one entry point for user actions, whatever their origin.
    pub fn apply(&mut self, command: &Command) -> Result<Outcome, CommandError> {
        let outcome = self.model.apply(command)?;
        if outcome == Outcome::Changed {
            self.sync();
        }
        Ok(outcome)
    }

    /// Makes surfaces, focus and the screen match the model.
    pub fn sync(&mut self) {
        let placements = self.model.placements();
        self.stack = placements.iter().map(|p| p.window_id).collect();
        self.events_dirty = true;
        let border = self.settings.current.border_width;
        let focused = self.model.focused();

        for (id, mapped) in &mut self.windows {
            let place = placements.iter().find(|p| p.window_id == *id);
            if let Some(place) = place {
                (mapped.rect, mapped.kind) = (place.rect, place.kind);
                mapped.border_width = border_for(place.kind, border);
                let c = mapped.content();
                let overlap = Rectangle::from_size((c.w, c.h).into());
                mapped.window.output_enter(&self.output, overlap);
            } else if mapped.visible {
                mapped.window.output_leave(&self.output);
            }
            mapped.visible = place.is_some();
            mapped.window.set_activated(focused == Some(*id));
            if let Some(toplevel) = mapped.window.toplevel() {
                let c = mapped.content();
                set_pending(toplevel, Some((c.w, c.h)), mapped.kind);
                toplevel.send_pending_configure();
            }
        }

        // A tile may be carried to another workspace; nothing else survives
        // its window going out of sight.
        if self.drag.as_ref().is_some_and(|d| !d.carries_tile() && !self.stack.contains(&d.window))
        {
            self.cancel_drag();
        }

        let surface = self.keyboard_target();
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.current_focus() != surface
        {
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        }
        self.refresh_pointer_focus();
        self.queue_redraw();
    }

    /// Tells the pointer what is under it now that things may have moved.
    pub fn refresh_pointer_focus(&mut self) {
        let Some(pointer) = self.seat.get_pointer().filter(|_| self.drag.is_none()) else {
            return;
        };
        let location = pointer.current_location();
        let under = self.surface_under(location);
        if pointer.current_focus() == under.as_ref().map(|(s, _)| s.clone()) {
            return;
        }
        let event = MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time: smithay::backend::input::InputTime::now(),
        };
        pointer.motion(self, under, &event);
        pointer.frame(self);
    }

    pub fn window_id(&self, surface: &WlSurface) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, m)| toplevel_surface(m).as_ref() == Some(surface))
            .map(|(id, _)| *id)
    }

    /// Handles a commit on a toplevel's root surface: the xdg-shell
    /// configure / first buffer / unmap state machine.
    pub fn toplevel_committed(&mut self, surface: &WlSurface) {
        let has_buffer =
            with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false);

        if let Some(id) = self.window_id(surface) {
            if has_buffer {
                self.windows[&id].window.on_commit();
                self.adopt_client_size(id);
            } else if let Some(mapped) = self.unmap(id) {
                self.unmapped.push(UnmappedWindow { window: mapped.window, zoom: None });
            }
            return;
        }

        let Some(index) = self.unmapped.iter().position(|u| u.is(surface)) else {
            return;
        };
        if has_buffer {
            let unmapped = self.unmapped.swap_remove(index);
            self.map(unmapped);
            return;
        }
        let unmapped = &self.unmapped[index];
        let Some(toplevel) = unmapped.window.toplevel() else {
            return;
        };
        if toplevel.is_initial_configure_sent() {
            return;
        }
        let rules = self.rules_for(toplevel);
        let zoom = unmapped.zoom.or(zoom_of(&rules));
        if rules.floating.unwrap_or_else(|| wants_floating(toplevel)) && zoom.is_none() {
            // Without a rule, the client knows best how large it should be.
            set_pending(toplevel, rules.size, WindowKind::Floating);
        } else {
            // Predict the tile on a scratch copy, so the first frame already
            // has the right size without reserving space for a client that
            // may never draw.
            let mut trial = self.model.clone();
            let id = trial.add_window();
            if let Some(workspace) = rules.workspace {
                trial.assign(id, workspace);
                // Its size there, not whether it is visible, is the question.
                let _ = trial.apply(&Command::SelectWorkspace { workspace });
            }
            if zoom.is_some() && trial.focused() == Some(id) {
                trial.set_zoom(id, zoom);
            }
            if let Some(place) = trial.placement(id) {
                let border = border_for(place.kind, self.settings.current.border_width);
                let c = place.rect.inset(border);
                set_pending(toplevel, Some((c.w, c.h)), place.kind);
            }
        }
        toplevel.send_configure();
    }

    fn map(&mut self, UnmappedWindow { window, zoom }: UnmappedWindow) {
        window.on_commit();
        let rules = window.toplevel().map(|t| self.rules_for(t)).unwrap_or_default();
        let zoom = zoom.or(zoom_of(&rules));
        let border = 2 * self.settings.current.border_width;
        let dialog =
            window.toplevel().filter(|t| rules.floating.unwrap_or_else(|| wants_floating(t)));
        let id = if let Some(toplevel) = dialog {
            let size = rules.size.unwrap_or_else(|| window.geometry().size.into());
            let parent = toplevel.parent().and_then(|p| self.window_id(&p));
            self.model.add_floating(size.0 + border, size.1 + border, parent)
        } else {
            self.model.add_window()
        };
        if let Some(workspace) = rules.workspace {
            self.model.assign(id, workspace);
        }
        // Not if it was put behind someone else's fullscreen window.
        if zoom.is_some() && self.model.focused() == Some(id) {
            self.model.set_zoom(id, zoom);
        }
        tracing::info!(id = id.0, "window mapped");
        let mapped = MappedWindow {
            window,
            rect: Rect::default(),
            kind: WindowKind::Tiled,
            border_width: 0,
            anchor: Vec::new(),
            visible: false,
            border: Default::default(),
        };
        self.windows.insert(id, mapped);
        self.sync();
    }

    fn rules_for(&self, toplevel: &ToplevelSurface) -> RuleEffect {
        let (app_id, title) = identity(toplevel);
        let text = Option::unwrap_or_default;
        self.settings.current.rules_for(&text(app_id), &text(title))
    }

    /// A floating client may refuse the size it was given, or change size on
    /// its own. Once it has seen our latest request, its answer is final.
    fn adopt_client_size(&mut self, id: WindowId) {
        let mapped = &self.windows[&id];
        if mapped.kind != WindowKind::Floating {
            return;
        }
        let Some(toplevel) = mapped.window.toplevel() else {
            return;
        };
        let acked = toplevel.with_committed_state(|s| s.and_then(|s| s.size));
        let actual = mapped.window.geometry().size;
        let asked = mapped.content();
        if acked != Some((asked.w, asked.h).into()) || actual == (asked.w, asked.h).into() {
            return;
        }
        let border = 2 * mapped.border_width;
        let (w, h) = (actual.w + border, actual.h + border);
        if self.model.float_resized(id, w, h, &mapped.anchor) {
            self.sync();
        }
    }

    /// A client asks to enter (`Some`) or leave maximized or fullscreen.
    pub fn client_zoom_request(&mut self, toplevel: &ToplevelSurface, zoom: Option<Zoom>) {
        let surface = toplevel.wl_surface();
        if let Some(id) = self.window_id(surface) {
            if self.model.set_zoom(id, zoom) {
                self.sync();
            }
        } else if let Some(unmapped) = self.unmapped.iter_mut().find(|u| u.is(surface)) {
            unmapped.zoom = zoom;
        }
        // The protocol wants an answer even when nothing changes. Before the
        // initial commit, the initial configure is that answer.
        if toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }

    pub fn toplevel_gone(&mut self, surface: &WlSurface) {
        self.unmapped.retain(|u| !u.is(surface));
        if let Some(id) = self.window_id(surface) {
            self.unmap(id);
        }
    }

    fn unmap(&mut self, id: WindowId) -> Option<MappedWindow> {
        let mapped = self.windows.remove(&id)?;
        self.model.remove_window(id);
        if self.drag.as_ref().is_some_and(|d| d.window == id) {
            self.cancel_drag();
        }
        tracing::info!(id = id.0, "window unmapped");
        self.sync();
        Some(mapped)
    }

    /// Sends the scale to a surface; clients then draw at native resolution.
    pub fn announce_scale(&self, surface: &WlSurface) {
        let scale = self.output.current_scale();
        with_states(surface, |data| {
            send_surface_state(surface, data, scale.integer_scale(), Transform::Normal);
            with_fractional_scale(data, |f| f.set_preferred_scale(scale.fractional_scale()));
        });
    }

    /// The surface under a point, with that surface's global position.
    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let hit = |m: &MappedWindow, kind| {
            let origin = m.surface_origin();
            m.window
                .surface_under(pos - origin.to_f64(), kind)
                .map(|(surface, offset)| (surface, (offset + origin).to_f64()))
        };
        let (above, below) = self.shown_layers();
        let layer = |layers| self.layer_under(layers, pos).map(|(_, surface, at)| (surface, at));
        // Popups may reach over neighbouring windows, so they come first.
        let top_down = || self.stack.iter().rev().filter_map(|id| self.windows.get(id));
        if let Some(found) =
            top_down().find_map(|m| hit(m, WindowSurfaceType::POPUP)).or_else(|| layer(above))
        {
            return Some(found);
        }
        let Some(mapped) = top_down().find(|m| m.rect.contains(pos.x, pos.y)) else {
            return layer(below);
        };
        if !mapped.content().contains(pos.x, pos.y) {
            return None;
        }
        hit(mapped, WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE)
    }

    pub fn keyboard_focus(&self) -> Option<WlSurface> {
        self.seat.get_keyboard().and_then(|k| k.current_focus())
    }

    /// The window under a point, unless a bar or launcher covers it.
    pub fn window_at(&self, pos: Point<f64, Logical>) -> Option<WindowId> {
        if self.layer_under(self.shown_layers().0, pos).is_some() {
            return None;
        }
        let hit =
            |id: &&WindowId| self.windows.get(id).is_some_and(|m| m.rect.contains(pos.x, pos.y));
        self.stack.iter().rev().find(hit).copied()
    }

    // --- output and frames -------------------------------------------------

    pub fn output_resized(&mut self) {
        let size = self.backend.window_size();
        let scale = self.backend.scale_factor();
        let mode = Mode { size, refresh: 60_000 };
        self.output.change_current_state(
            Some(mode),
            Some(Transform::Flipped180),
            Some(Scale::Fractional(scale)),
            Some((0, 0).into()),
        );
        self.output.set_preferred(mode);
        let logical = size.to_f64().to_logical(scale).to_i32_floor::<i32>();
        self.model.set_area(Rect::new(0, 0, logical.w.max(1), logical.h.max(1)));
        layer_map_for_output(&self.output).arrange();
        for mapped in self.windows.values() {
            mapped.window.with_surfaces(|surface, data| {
                let scale = self.output.current_scale();
                send_surface_state(surface, data, scale.integer_scale(), Transform::Normal);
                with_fractional_scale(data, |f| f.set_preferred_scale(scale.fractional_scale()));
            });
        }
        self.layers_changed();
        self.sync();
    }

    /// Requests one frame. Nothing is drawn while nothing asks for it.
    pub fn queue_redraw(&mut self) {
        if !self.redraw_queued {
            self.redraw_queued = true;
            self.backend.window().request_redraw();
        }
    }

    pub fn redraw(&mut self) {
        self.redraw_queued = false;
        match self.render() {
            Ok(true) => self.send_frames(),
            // Nothing was presented, so nothing paces us: answer frame
            // callbacks one refresh later, or clients would spin.
            Ok(false) if !self.frame_timer_armed => {
                let timer = Timer::from_duration(Duration::from_micros(16_667));
                let armed = self.loop_handle.insert_source(timer, |_, _, state| {
                    state.frame_timer_armed = false;
                    state.send_frames();
                    TimeoutAction::Drop
                });
                self.frame_timer_armed = armed.is_ok();
            }
            Ok(false) => {}
            Err(e) => tracing::error!("render failed: {e:#}"),
        }
        self.popups.cleanup();
    }

    fn send_frames(&self) {
        let now = self.start.elapsed();
        let (above, below) = self.shown_layers();
        let map = layer_map_for_output(&self.output);
        for layer in above.iter().chain(below).flat_map(|l| map.layers_on(*l)) {
            layer.send_frame(&self.output, now, Some(Duration::ZERO), |_, _| {
                Some(self.output.clone())
            });
        }
        for mapped in self.windows.values().filter(|m| m.visible) {
            mapped.window.send_frame(&self.output, now, Some(Duration::ZERO), |_, _| {
                Some(self.output.clone())
            });
        }
    }

    // --- child processes ---------------------------------------------------

    /// Starts a client on this instance's sockets. Our own environment is
    /// never modified, so nothing leaks to or from the host session.
    pub fn spawn(&mut self, program: &str, args: &[String]) {
        let child = Process::new(program)
            .args(args)
            .env("WAYLAND_DISPLAY", &self.socket_name)
            .env(wm_ipc::SOCKET_ENV, &self.ipc_path)
            .env("XDG_CURRENT_DESKTOP", "laikawm")
            .env("XDG_SESSION_TYPE", "wayland")
            // No XWayland yet: the host's X server must not be used silently.
            .env_remove("DISPLAY")
            .env_remove("SWAYSOCK")
            .env_remove("I3SOCK")
            .spawn();
        match child {
            Ok(child) => self.children.push(child),
            Err(e) => tracing::error!("cannot start '{program}': {e}"),
        }
    }

    pub fn reap_children(&mut self) {
        self.children.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    }
}

impl Drop for State {
    fn drop(&mut self) {
        crate::ipc::remove_socket(&self.ipc_path);
    }
}

pub fn toplevel_surface(mapped: &MappedWindow) -> Option<WlSurface> {
    mapped.window.toplevel().map(|t| t.wl_surface().clone())
}

impl UnmappedWindow {
    fn is(&self, surface: &WlSurface) -> bool {
        self.window.toplevel().is_some_and(|t| t.wl_surface() == surface)
    }
}

fn border_for(kind: WindowKind, width: i32) -> i32 {
    if kind == WindowKind::Fullscreen { 0 } else { width }
}

fn zoom_of(rules: &RuleEffect) -> Option<Zoom> {
    match (rules.fullscreen, rules.maximized) {
        (Some(true), _) => Some(Zoom::Fullscreen),
        (_, Some(true)) => Some(Zoom::Maximized),
        _ => None,
    }
}

/// App id and title.
pub fn identity(toplevel: &ToplevelSurface) -> (Option<String>, Option<String>) {
    with_states(toplevel.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
        let data = data.lock().ok()?;
        Some((data.app_id.clone(), data.title.clone()))
    })
    .unwrap_or_default()
}

/// Dialogs and windows that cannot be resized make poor tiles.
fn wants_floating(toplevel: &ToplevelSurface) -> bool {
    let fixed_size = with_states(toplevel.wl_surface(), |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let SurfaceCachedState { min_size, max_size, .. } = *cached.current();
        min_size == max_size && min_size.w > 0 && min_size.h > 0
    });
    fixed_size || toplevel.parent().is_some()
}

fn set_pending(toplevel: &ToplevelSurface, size: Option<(i32, i32)>, kind: WindowKind) {
    use xdg_toplevel::State as Xdg;
    toplevel.with_pending_state(|state| {
        state.size = size.map(Into::into);
        for (flag, on) in [
            (Xdg::TiledLeft, kind == WindowKind::Tiled),
            (Xdg::TiledRight, kind == WindowKind::Tiled),
            (Xdg::TiledTop, kind == WindowKind::Tiled),
            (Xdg::TiledBottom, kind == WindowKind::Tiled),
            (Xdg::Maximized, kind == WindowKind::Maximized),
            (Xdg::Fullscreen, kind == WindowKind::Fullscreen),
        ] {
            if on {
                state.states.set(flag);
            } else {
                state.states.unset(flag);
            }
        }
    });
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}
