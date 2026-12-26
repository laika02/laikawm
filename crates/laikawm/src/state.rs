//! Compositor state, and the glue between [`Model`] and live surfaces.

use std::{
    collections::HashMap,
    ffi::OsString,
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
    desktop::{PopupManager, Window, WindowSurfaceType, space::SpaceElement},
    input::{Seat, SeatState, keyboard::Keycode, pointer::MotionEvent},
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, LoopSignal, Mode as PollMode, PostAction,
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
        shell::xdg::{ToplevelSurface, XdgShellState, decoration::XdgDecorationState},
        shm::ShmState,
        socket::ListeningSocketSource,
        viewporter::ViewporterState,
    },
};
use wm_core::{Command, CommandError, LayoutParams, Model, Outcome, Rect, WindowId};

use crate::{
    input::{KeyMode, ModKey},
    nested::Backend,
};

/// Border width in logical pixels, drawn inside the tile.
pub const BORDER: i32 = 2;

pub struct MappedWindow {
    pub window: Window,
    /// Tile rectangle including the border. Kept while hidden.
    pub tile: Rect,
    pub visible: bool,
    /// Persistent buffers, so damage tracking recognises unchanged borders.
    pub border: [SolidColorBuffer; 4],
}

impl MappedWindow {
    /// Where the window's visible geometry starts, inside the border.
    pub fn content(&self) -> Rect {
        self.tile.inset(BORDER)
    }

    /// Where the surface's own origin lies. It differs from `content` when
    /// the client draws shadows outside its window geometry.
    pub fn surface_origin(&self) -> Point<i32, Logical> {
        let c = self.content();
        Point::from((c.x, c.y)) - self.window.geometry().loc
    }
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
    /// Toplevels that have not attached a first buffer yet.
    pub unmapped: Vec<Window>,
    children: Vec<Child>,

    pub backend: Backend,
    pub output: Output,
    pub damage_tracker: OutputDamageTracker,
    redraw_queued: bool,
    pub frame_timer_armed: bool,

    pub mod_key: ModKey,
    pub key_mode: KeyMode,
    /// Keys whose press triggered a binding; their release is ours too.
    pub swallowed_keys: Vec<Keycode>,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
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
        mod_key: ModKey,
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
            DmabufFeedbackBuilder::new(node.dev_id(), formats.clone())
                .build()
                .ok()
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
        seat.add_keyboard(Default::default(), 400, 30)
            .map_err(|e| anyhow!("keymap: {e:?}"))?;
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
                if let Err(e) = state
                    .display_handle
                    .insert_client(stream, Arc::new(ClientState::default()))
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
            model: Model::new(Rect::new(0, 0, 1, 1), LayoutParams::default()),
            windows: HashMap::new(),
            unmapped: Vec::new(),
            children: Vec::new(),
            backend,
            output,
            damage_tracker,
            redraw_queued: false,
            frame_timer_armed: false,
            mod_key,
            key_mode: KeyMode::Normal,
            swallowed_keys: Vec::new(),
            compositor_state: CompositorState::new_v6::<State>(&dh),
            xdg_shell_state: XdgShellState::new::<State>(&dh),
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
        let placements: HashMap<_, _> = self
            .model
            .placements()
            .into_iter()
            .map(|p| (p.window_id, p.rect))
            .collect();
        let focused = self.model.focused();

        for (id, mapped) in &mut self.windows {
            let tile = placements.get(id).copied();
            if let Some(tile) = tile {
                mapped.tile = tile;
                let c = mapped.content();
                let overlap = Rectangle::from_size((c.w, c.h).into());
                mapped.window.output_enter(&self.output, overlap);
            } else if mapped.visible {
                mapped.window.output_leave(&self.output);
            }
            mapped.visible = tile.is_some();
            mapped.window.set_activated(focused == Some(*id));
            if let Some(toplevel) = mapped.window.toplevel() {
                configure_tile(toplevel, mapped.tile);
                toplevel.send_pending_configure();
            }
        }

        let surface = focused
            .and_then(|id| self.windows.get(&id))
            .and_then(toplevel_surface);
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.current_focus() != surface
        {
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        }
        self.refresh_pointer_focus();
        self.queue_redraw();
    }

    /// Tells the pointer what is under it now that things may have moved.
    fn refresh_pointer_focus(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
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
            } else if let Some(mapped) = self.unmap(id) {
                self.unmapped.push(mapped.window);
            }
            return;
        }

        let Some(index) = self
            .unmapped
            .iter()
            .position(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
        else {
            return;
        };
        if has_buffer {
            let window = self.unmapped.swap_remove(index);
            window.on_commit();
            let id = self.model.add_window();
            tracing::info!(id = id.0, "window mapped");
            self.windows.insert(
                id,
                MappedWindow {
                    window,
                    tile: Rect::default(),
                    visible: false,
                    border: Default::default(),
                },
            );
            self.sync();
        } else if let Some(toplevel) = self.unmapped[index].toplevel()
            && !toplevel.is_initial_configure_sent()
        {
            // Predict the tile on a scratch copy, so the first frame already
            // has the right size without reserving space for a client that
            // may never draw.
            let mut trial = self.model.clone();
            let id = trial.add_window();
            if let Some(p) = trial.placements().into_iter().find(|p| p.window_id == id) {
                configure_tile(toplevel, p.rect);
            }
            toplevel.send_configure();
        }
    }

    pub fn toplevel_gone(&mut self, surface: &WlSurface) {
        self.unmapped
            .retain(|w| w.toplevel().is_some_and(|t| t.wl_surface() != surface));
        if let Some(id) = self.window_id(surface) {
            self.unmap(id);
        }
    }

    fn unmap(&mut self, id: WindowId) -> Option<MappedWindow> {
        let mapped = self.windows.remove(&id)?;
        self.model.remove_window(id);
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
        let visible = || self.windows.values().filter(|m| m.visible);
        // Popups may reach over neighbouring tiles, so they are tested first.
        visible()
            .find_map(|m| hit(m, WindowSurfaceType::POPUP))
            .or_else(|| {
                let mapped = visible().find(|m| m.content().contains(pos.x, pos.y))?;
                hit(
                    mapped,
                    WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE,
                )
            })
    }

    pub fn window_at(&self, pos: Point<f64, Logical>) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, m)| m.visible && m.tile.contains(pos.x, pos.y))
            .map(|(id, _)| *id)
    }

    // --- output and frames -------------------------------------------------

    pub fn output_resized(&mut self) {
        let size = self.backend.window_size();
        let scale = self.backend.scale_factor();
        let mode = Mode {
            size,
            refresh: 60_000,
        };
        self.output.change_current_state(
            Some(mode),
            Some(Transform::Flipped180),
            Some(Scale::Fractional(scale)),
            Some((0, 0).into()),
        );
        self.output.set_preferred(mode);
        let logical = size.to_f64().to_logical(scale).to_i32_floor::<i32>();
        self.model
            .set_area(Rect::new(0, 0, logical.w.max(1), logical.h.max(1)));
        for mapped in self.windows.values() {
            mapped.window.with_surfaces(|surface, data| {
                let scale = self.output.current_scale();
                send_surface_state(surface, data, scale.integer_scale(), Transform::Normal);
                with_fractional_scale(data, |f| f.set_preferred_scale(scale.fractional_scale()));
            });
        }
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
        for mapped in self.windows.values().filter(|m| m.visible) {
            mapped
                .window
                .send_frame(&self.output, now, Some(Duration::ZERO), |_, _| {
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
        self.children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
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

fn configure_tile(toplevel: &ToplevelSurface, tile: Rect) {
    let content = tile.inset(BORDER);
    toplevel.with_pending_state(|state| {
        state.size = Some((content.w, content.h).into());
        for edge in [
            xdg_toplevel::State::TiledLeft,
            xdg_toplevel::State::TiledRight,
            xdg_toplevel::State::TiledTop,
            xdg_toplevel::State::TiledBottom,
        ] {
            state.states.set(edge);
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
