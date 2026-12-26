//! Smithay protocol callbacks.

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        renderer::{ImportDma, utils::on_commit_buffer_handler},
    },
    desktop::{
        PopupGrab, PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window,
        find_popup_root_surface, get_popup_toplevel_coords,
    },
    input::{
        Seat, SeatHandler, SeatState,
        dnd::{DnDGrab, DndGrabHandler, GrabType, Source},
        pointer::{CursorImageStatus, Focus},
        tablet::TabletSeatHandler,
    },
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode,
            shell::server::xdg_toplevel::ResizeEdge,
        },
        wayland_server::{
            Client, Resource,
            protocol::{
                wl_buffer::WlBuffer, wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface,
            },
        },
    },
    utils::{Point, Rectangle, Serial},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler, CompositorState, get_parent,
            is_sync_subsurface,
        },
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        fractional_scale::FractionalScaleHandler,
        output::OutputHandler,
        pointer_constraints::PointerConstraintsHandler,
        selection::{
            SelectionHandler,
            data_device::{
                DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
            },
            primary_selection::{
                PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
            },
        },
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
            decoration::XdgDecorationHandler,
        },
        shm::{ShmHandler, ShmState},
    },
};
use wm_core::{Direction, WindowId, Zoom};

use crate::state::{ClientState, State, UnmappedWindow, toplevel_surface};

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Every client is inserted with ClientState in State::new.
        &client
            .get_data::<ClientState>()
            .expect("client without ClientState")
            .compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        self.announce_scale(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface)
            && !popup.is_initial_configure_sent()
            && let Err(e) = popup.send_configure()
        {
            tracing::warn!("popup configure: {e}");
        }
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            self.toplevel_committed(&root);
        }
        self.queue_redraw();
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // Configured on its first commit, mapped on its first buffer.
        let window = Window::new_wayland_window(surface);
        self.unmapped.push(UnmappedWindow { window, zoom: None });
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.toplevel_gone(surface.wl_surface());
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.constrain_popup(&surface);
        if let Err(e) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            tracing::warn!("popup: {e}");
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.constrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.queue_redraw();
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else {
            return;
        };
        let popup = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&popup) else {
            return;
        };
        if self.window_id(&root).is_none() {
            return;
        }
        let Ok(mut grab): Result<PopupGrab<State>, _> =
            self.popups.grab_popup(root, popup, &seat, serial)
        else {
            return;
        };
        let previous = grab.previous_serial().unwrap_or(serial);
        let (keyboard, pointer) = (seat.get_keyboard(), seat.get_pointer());
        // Someone else's grab (a drag, another client's menu) wins.
        let blocked = keyboard
            .as_ref()
            .is_some_and(|k| k.is_grabbed() && !k.has_grab(serial) && !k.has_grab(previous))
            || pointer
                .as_ref()
                .is_some_and(|p| p.is_grabbed() && !p.has_grab(serial) && !p.has_grab(previous));
        if blocked {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        if let Some(keyboard) = keyboard {
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = pointer {
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        if let Some((id, button)) = self.client_grab(&surface, serial) {
            self.start_move(id, button, true);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: ResizeEdge,
    ) {
        use Direction::*;
        let edges = match edges {
            ResizeEdge::Top => vec![Up],
            ResizeEdge::Bottom => vec![Down],
            ResizeEdge::Left => vec![Left],
            ResizeEdge::Right => vec![Right],
            ResizeEdge::TopLeft => vec![Up, Left],
            ResizeEdge::TopRight => vec![Up, Right],
            ResizeEdge::BottomLeft => vec![Down, Left],
            ResizeEdge::BottomRight => vec![Down, Right],
            _ => return,
        };
        if let Some((id, button)) = self.client_grab(&surface, serial) {
            self.start_resize(id, button, Some(edges));
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.client_zoom_request(&surface, Some(Zoom::Maximized));
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.client_zoom_request(&surface, None);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        self.client_zoom_request(&surface, Some(Zoom::Fullscreen));
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.client_zoom_request(&surface, None);
    }

    // minimize_request keeps its default: ignored. There is no minimized
    // state to put a window in (PROJECT.md §4.4).
}

impl State {
    /// Checks that an interactive request stems from a button press on this
    /// very window, and returns that button.
    fn client_grab(&self, toplevel: &ToplevelSurface, serial: Serial) -> Option<(WindowId, u32)> {
        let pointer = self.seat.get_pointer().filter(|p| p.has_grab(serial))?;
        let start = pointer.grab_start_data()?;
        let (focus, _) = start.focus?;
        let surface = toplevel.wl_surface();
        if !focus.id().same_client_as(&surface.id()) {
            return None;
        }
        Some((self.window_id(surface)?, start.button))
    }

    fn constrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Some(mapped) = self
            .windows
            .values()
            .find(|m| toplevel_surface(m).as_ref() == Some(&root))
        else {
            return;
        };
        let Some(mode) = self.output.current_mode() else {
            return;
        };
        let scale = self.output.current_scale().fractional_scale();
        let size = mode.size.to_f64().to_logical(scale).to_i32_floor();
        // Positioners work relative to the parent's window geometry.
        let content = mapped.content();
        let mut target = Rectangle::from_size(size);
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= Point::from((content.x, content.y));
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

impl XdgDecorationHandler for State {
    // Borders are ours, so ask clients to leave out their title bars.
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(Mode::ServerSide));
    }
    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: Mode) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(Mode::ServerSide));
        // Before the initial commit, the initial configure carries the mode.
        if toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }
    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.request_mode(toplevel, Mode::ServerSide);
    }
    fn decoration_destroyed(&mut self, _toplevel: ToplevelSurface) {}
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<State> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        if self.drag.is_some() {
            return;
        }
        // The host draws the cursor. Client-supplied cursor surfaces are not
        // forwarded yet and show as the default arrow.
        let window = self.backend.window();
        window.set_cursor_visible(!matches!(image, CursorImageStatus::Hidden));
        let icon = match image {
            CursorImageStatus::Named(icon) => icon,
            _ => Default::default(),
        };
        window.set_cursor(icon.into());
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|s| self.display_handle.get_client(s.id()).ok());
        set_data_device_focus(&self.display_handle, seat, client.clone());
        set_primary_focus(&self.display_handle, seat, client);
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        match self.backend.renderer().import_dmabuf(&dmabuf, None) {
            Ok(_) => {
                let _ = notifier.successful::<State>();
            }
            Err(e) => {
                tracing::warn!("dmabuf import failed: {e}");
                notifier.failed();
            }
        }
    }
}

impl WaylandDndGrabHandler for State {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        _icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        kind: GrabType,
    ) {
        let start = seat
            .get_pointer()
            .and_then(|p| Some((p.grab_start_data()?, p)));
        match (kind, start) {
            (GrabType::Pointer, Some((start, pointer))) => {
                let grab = DnDGrab::new_pointer(&self.display_handle, start, source, seat);
                pointer.set_grab(self, grab, serial, Focus::Keep);
            }
            _ => source.cancel(),
        }
    }
}

impl SelectionHandler for State {
    type SelectionUserData = ();
}
impl DataDeviceHandler for State {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}
impl PrimarySelectionHandler for State {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}
impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}
impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}
impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        self.announce_scale(&surface);
    }
}
impl TabletSeatHandler for State {
    type ToolFocus = WlSurface;
}
impl DndGrabHandler for State {}
impl PointerConstraintsHandler for State {}
impl OutputHandler for State {}

smithay::delegate_dispatch2!(State);
