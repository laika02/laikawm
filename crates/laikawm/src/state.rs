//! Compositor state, and the glue between [`Model`] and live surfaces.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::OsString,
    io::Write,
    os::unix::net::UnixStream,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::Stdio,
    process::{Child, Command as Process},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use nix::sys::signal::SigSet;
use serde_json::json;
use smithay::{
    backend::{
        egl::EGLDevice,
        renderer::{
            ImportDma,
            element::{Id, solid::SolidColorBuffer},
            utils::{CommitCounter, with_renderer_surface_state},
        },
    },
    desktop::{
        LayerSurface, PopupManager, Window, WindowSurfaceType, utils::under_from_surface_tree,
    },
    input::{
        Seat, SeatState,
        keyboard::Keycode,
        pointer::{CursorImageStatus, MotionEvent},
    },
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, LoopSignal, Mode as PollMode, PostAction,
            generic::Generic,
        },
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Clock, Logical, Monotonic, Point, SERIAL_COUNTER},
    wayland::{
        alpha_modifier::AlphaModifierState,
        compositor::{CompositorClientState, CompositorState, with_states},
        content_type::ContentTypeState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::{DmabufFeedbackBuilder, DmabufState},
        drm_syncobj::{DrmSyncobjState, supports_syncobj_eventfd},
        foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState},
        fractional_scale::FractionalScaleManagerState,
        idle_inhibit::IdleInhibitManagerState,
        idle_notify::IdleNotifierState,
        image_capture_source::{OutputCaptureSourceState, ToplevelCaptureSourceState},
        image_copy_capture::ImageCopyCaptureState,
        input_method::InputMethodManagerState,
        keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        security_context::SecurityContextState,
        selection::{
            data_device::DataDeviceState, ext_data_control,
            primary_selection::PrimarySelectionState, wlr_data_control,
        },
        session_lock::SessionLockManagerState,
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{
                SurfaceCachedState, ToplevelSurface, XdgShellState, XdgToplevelSurfaceData,
                decoration::XdgDecorationState,
            },
        },
        shm::ShmState,
        single_pixel_buffer::SinglePixelBufferState,
        socket::ListeningSocketSource,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::XdgActivationState,
    },
};
use wm_config::RuleEffect;
use wm_core::{
    Command, CommandError, Direction, Model, Outcome, OutputId, Placement, Rect, WindowId,
    WindowKind, WorkspaceId, Zoom,
};

use crate::{
    animation::{Drawn, Ghost, Motion, Strip},
    backend::Backend,
    blur::Backdrop,
    capture::Capture,
    config::Settings,
    cursor::Cursors,
    drag::Drag,
    effects::{Frame, Shaders},
    hooks::Running,
    input::Repeating,
    ipc::Published,
    lock::Lock,
    night::Night,
    outputs::Screen,
    profiler::Profiler,
    prompt::Prompt,
    swipe::{Slide, Swipe},
    wallpaper::WallpaperRing,
    workspaces::Watcher,
    xwayland::XWayland,
};

/// Space between tabs, and between them and the window.
const TAB_GAP: i32 = 2;

/// How long a client may take to answer a request for another size. What it
/// does later is its own idea: some never answer if nothing changes for them.
const ANSWER: Duration = Duration::from_secs(1);

/// The size a floating client really has, where that may differ from what the
/// model has and the client is asked for. Its window is shown with this one.
pub struct OwnSize {
    /// Border included.
    pub size: (i32, i32),
    /// The rectangle in the model.
    pub asked: Rect,
}

pub struct MappedWindow {
    pub window: Window,
    /// Outer rectangle including the border. Kept while hidden.
    pub rect: Rect,
    pub kind: WindowKind,
    /// The output of its workspace. It may reach over to others.
    pub output: OutputId,
    /// Drawn inside `rect`.
    pub border_width: i32,
    /// The tabs sharing its tile, itself included; empty if there are none.
    pub tabs: Vec<WindowId>,
    /// Height of the strip that shows them, inside the border.
    pub tab_bar: i32,
    pub tab_buffers: Vec<SolidColorBuffer>,
    /// Edges that stay put if a floating client picks its own size.
    pub anchor: Vec<Direction>,
    /// While the pointer resizes it, and until the client has answered.
    pub own_size: Option<OwnSize>,
    /// When it was asked for another size than it has, until it answers.
    pub asked_at: Option<Instant>,
    pub visible: bool,
    /// Persistent buffers, so damage tracking recognises unchanged borders.
    pub border: [SolidColorBuffer; 4],
    /// The same for rounded borders, shadows and dimming.
    pub ring: Frame,
    pub shadow: Frame,
    pub shade: Frame,
    pub look: Look,
    pub backdrop: Id,
    /// Its way to `rect`, if it is not there yet.
    pub motion: Option<Motion>,
    /// How far a swipe has moved it sideways.
    pub shift: i32,
    pub drawn: Drawn,
    /// It has not been given a place before.
    pub fresh: bool,
    /// For taskbars and for choosing what to capture.
    pub listed: ForeignToplevelHandle,
}

/// What window rules say about a window's appearance.
pub struct Look {
    pub opacity: f32,
    pub dim: bool,
    pub blur: bool,
    pub material: Option<String>,
    /// Instead of the usual border width.
    pub border: Option<i32>,
    /// Instead of that while it floats.
    pub floating_border: Option<i32>,
    pub keep_centered: bool,
}

impl Look {
    pub fn new(rules: &RuleEffect) -> Self {
        Self {
            opacity: rules.opacity.unwrap_or(1.0) as f32,
            dim: rules.dim.unwrap_or(true),
            blur: rules.blur.unwrap_or(true),
            material: rules.material.clone().filter(|n| n != wm_config::Material::NONE),
            border: rules.border,
            floating_border: rules.floating_border,
            keep_centered: rules.keep_centered.unwrap_or(false),
        }
    }

    fn border_for(&self, kind: WindowKind, usual: i32) -> i32 {
        let border = self.border.unwrap_or(usual);
        match kind {
            WindowKind::Fullscreen => 0,
            WindowKind::Floating => self.floating_border.unwrap_or(border),
            WindowKind::Tiled | WindowKind::Maximized => border,
        }
    }
}

/// The part of an outer rectangle that is left for the client.
pub fn content_in(rect: Rect, border: i32, tab_bar: i32) -> Rect {
    let r = rect.inset(border);
    Rect { y: r.y + tab_bar, h: (r.h - tab_bar).max(1), ..r }
}

/// Where each tab is in the strip on top.
pub fn tab_rects_in(
    rect: Rect,
    border: i32,
    tab_bar: i32,
    tabs: &[WindowId],
) -> Vec<(WindowId, Rect)> {
    let r = rect.inset(border);
    let (n, h) = (tabs.len() as i32, (tab_bar - TAB_GAP).max(0));
    let edge = |i: i32| r.x + (r.w + TAB_GAP) * i / n;
    let place = |i| Rect::new(edge(i), r.y, (edge(i + 1) - edge(i) - TAB_GAP).max(1), h);
    tabs.iter().zip(0..).map(|(id, i)| (*id, place(i))).collect()
}

impl MappedWindow {
    /// Where the window's visible geometry starts, inside the border.
    pub fn content(&self) -> Rect {
        content_in(self.rect, self.border_width, self.tab_bar)
    }

    /// The same for the size that the client is asked for.
    fn asked_content(&self) -> Rect {
        let rect = self.own_size.as_ref().map_or(self.rect, |own| own.asked);
        content_in(rect, self.border_width, self.tab_bar)
    }

    /// Where each tab is in the strip on top.
    pub fn tab_rects(&self) -> impl Iterator<Item = (WindowId, Rect)> {
        tab_rects_in(self.rect, self.border_width, self.tab_bar, &self.tabs).into_iter()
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
    pub clock: Clock<Monotonic>,
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    loop_signal: LoopSignal,
    pub socket_name: OsString,
    pub ipc_path: PathBuf,

    pub model: Model,
    /// Few and looked up all the time, so ordered rather than hashed.
    pub windows: BTreeMap<WindowId, MappedWindow>,
    /// Visible windows, bottom to top.
    pub stack: Vec<WindowId>,
    pub render_stack: Vec<WindowId>,
    /// A layer surface the user clicked to type into.
    pub focused_layer: Option<LayerSurface>,
    pub unmapped: Vec<UnmappedWindow>,
    pub drag: Option<Drag>,
    /// Where the dragged tile would land.
    pub drop_preview: Option<Rect>,
    pub preview_buffer: SolidColorBuffer,
    children: Vec<Child>,
    pub hooks: Running,
    pub night: Night,
    pub profiler: Option<Profiler>,
    /// Shown while it waits for an answer.
    pub prompt: Option<Prompt>,

    /// Pictures of windows that are going away.
    pub ghosts: Vec<Ghost>,
    /// Changes along with the settings for blur.
    pub blur_version: CommitCounter,
    pub backdrops: HashMap<OutputId, Option<Backdrop>>,
    /// Per-output ping-pong SHM texture ring for animated wallpapers.
    pub wallpapers: HashMap<OutputId, WallpaperRing>,
    /// Each output's workspace as of the last `sync`.
    pub shown_workspaces: HashMap<OutputId, WorkspaceId>,
    /// The next change of places is not to be animated.
    pub snap: bool,
    /// The next change of places comes from resizing.
    pub resizing: bool,

    pub backend: Backend,
    pub screens: Vec<Screen>,
    /// `None` if they do not compile; windows are then drawn plainly.
    pub shaders: Option<Shaders>,
    /// One over everything, if it is on.
    pub screen_shader: Option<crate::shader::ScreenShader>,
    pub shading: crate::shader::Shading,
    pub materials: crate::material::Materials,
    pub hdr: crate::hdr::Hdr,
    /// Whether to show its panel, if set by hand.
    pub profiler_forced: Option<bool>,
    pub cursors: Cursors,
    pub cursor: CursorImageStatus,
    /// What drag and drop shows at the pointer.
    pub dnd_icon: Option<WlSurface>,

    pub lock: Lock,
    /// Windows that asked for attention.
    pub urgent: HashSet<WindowId>,
    pub idle_inhibitors: Vec<WlSurface>,
    pub captures: Vec<Capture>,
    pub workspace_watchers: Vec<Watcher>,
    pub xwayland: Option<XWayland>,
    /// The touchpad swipe under way, and the workspace it pulls in.
    pub swipe: Option<Swipe>,
    pub slide: Option<Slide>,
    /// Workspaces that still move after a switch.
    pub strips: HashMap<OutputId, Strip>,
    /// A virtual keyboard has replaced the configured keymap.
    pub foreign_keymap: bool,

    pub settings: Settings,
    /// The active binding mode; `None` is the normal one.
    pub mode: Option<String>,
    /// Held keys whose bindings are repeating.
    pub repeating: Option<Repeating>,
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
    pub shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    pub wlr_data_control_state: wlr_data_control::DataControlState,
    pub ext_data_control_state: ext_data_control::DataControlState,
    pub session_lock_state: SessionLockManagerState,
    pub idle_notifier: IdleNotifierState<State>,
    pub activation_state: XdgActivationState,
    pub output_capture_state: OutputCaptureSourceState,
    pub toplevel_capture_state: ToplevelCaptureSourceState,
    pub copy_capture_state: ImageCopyCaptureState,
    pub foreign_toplevel_state: ForeignToplevelListState,
    pub syncobj_state: Option<DrmSyncobjState>,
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
        SinglePixelBufferState::new::<State>(&dh);
        AlphaModifierState::new::<State>(&dh);
        ContentTypeState::new::<State>(&dh);
        RelativePointerManagerState::new::<State>(&dh);
        PointerConstraintsState::new::<State>(&dh);
        PointerGesturesState::new::<State>(&dh);
        IdleInhibitManagerState::new::<State>(&dh);
        TextInputManagerState::new::<State>(&dh);
        InputMethodManagerState::new::<State, _>(&dh, ClientState::is_trusted);
        VirtualKeyboardManagerState::new::<State, _>(&dh, ClientState::is_trusted);
        SecurityContextState::new::<State, _>(&dh, ClientState::is_trusted);
        crate::workspaces::announce(&dh);
        crate::night::announce(&dh);
        let clock = Clock::<Monotonic>::new();
        PresentationState::new::<State>(&dh, clock.id() as u32);
        let primary_selection_state = PrimarySelectionState::new::<State>(&dh);
        let shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<State>(&dh);
        let syncobj_state = backend.native().map(|native| native.drm_fd()).and_then(|fd| {
            supports_syncobj_eventfd(&fd).then(|| DrmSyncobjState::new::<State>(&dh, fd))
        });
        let shaders = Shaders::new(backend.renderer())
            .inspect_err(|e| tracing::warn!("no rounded corners or shadows: {e}"))
            .ok();
        let config = &settings.current;
        let cursors = Cursors::new(config.cursor_theme.as_deref(), config.cursor_size);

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

        let mut state = Self {
            clock,
            idle_notifier: IdleNotifierState::new(&dh, handle.clone()),
            loop_handle: handle,
            loop_signal: event_loop.get_signal(),
            socket_name,
            ipc_path,
            model: Model::new(settings.current.layout),
            windows: BTreeMap::new(),
            stack: Vec::new(),
            render_stack: Vec::new(),
            focused_layer: None,
            unmapped: Vec::new(),
            drag: None,
            drop_preview: None,
            preview_buffer: SolidColorBuffer::default(),
            children: Vec::new(),
            backend,
            screens: Vec::new(),
            hooks: Running::default(),
            night: Night::default(),
            profiler: None,
            prompt: None,
            ghosts: Vec::new(),
            backdrops: HashMap::new(),
            wallpapers: HashMap::new(),
            shown_workspaces: HashMap::new(),
            snap: false,
            resizing: false,
            shaders,
            screen_shader: None,
            shading: Default::default(),
            materials: Default::default(),
            hdr: Default::default(),
            profiler_forced: None,
            cursors,
            cursor: CursorImageStatus::default_named(),
            dnd_icon: None,
            lock: Lock::Open,
            urgent: HashSet::new(),
            idle_inhibitors: Vec::new(),
            captures: Vec::new(),
            workspace_watchers: Vec::new(),
            xwayland: None,
            swipe: None,
            slide: None,
            strips: HashMap::new(),
            blur_version: CommitCounter::default(),
            foreign_keymap: false,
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
            layer_shell_state: WlrLayerShellState::new_with_filter::<State, _>(
                &dh,
                ClientState::is_trusted,
            ),
            wlr_data_control_state: wlr_data_control::DataControlState::new::<State, _>(
                &dh,
                Some(&primary_selection_state),
                ClientState::is_trusted,
            ),
            ext_data_control_state: ext_data_control::DataControlState::new::<State, _>(
                &dh,
                Some(&primary_selection_state),
                ClientState::is_trusted,
            ),
            session_lock_state: SessionLockManagerState::new::<State, _>(
                &dh,
                ClientState::is_trusted,
            ),
            activation_state: XdgActivationState::new::<State>(&dh),
            output_capture_state: OutputCaptureSourceState::new_with_filter::<State, _>(
                &dh,
                ClientState::is_trusted,
            ),
            toplevel_capture_state: ToplevelCaptureSourceState::new_with_filter::<State, _>(
                &dh,
                ClientState::is_trusted,
            ),
            copy_capture_state: ImageCopyCaptureState::new_with_filter::<State, _>(
                &dh,
                ClientState::is_trusted,
            ),
            foreign_toplevel_state: ForeignToplevelListState::new_with_filter::<State>(
                &dh,
                ClientState::is_trusted,
            ),
            syncobj_state,
            shm_state: ShmState::new::<State>(&dh, []),
            dmabuf_state,
            seat_state,
            data_device_state: DataDeviceState::new::<State>(&dh),
            primary_selection_state,
            shortcuts_inhibit_state,
            popups: PopupManager::default(),
            seat,
            display_handle: dh,
        };
        state.model.set_cross_outputs(state.settings.current.focus_crosses_outputs);
        state.model.set_fresh_at_end(state.settings.current.fresh_workspace_at_end);
        if state.backend.is_native() {
            state.scan_outputs();
            state.center_pointer();
        } else {
            state.arrange_nested_outputs();
        }
        Ok(state)
    }

    pub fn quit(&mut self) {
        self.neutral_gamma();
        self.loop_signal.stop();
    }

    /// Runs after every batch of events.
    pub fn after_events(&mut self) {
        self.update_gamma();
        self.draw_monitors();
        self.confirm_lock();
        if self.events_dirty {
            self.update_workspace_watchers();
        }
        self.publish_events();
        // Replies and events queued by any handler go out here.
        if let Err(e) = self.display_handle.flush_clients() {
            tracing::warn!("flushing clients: {e}");
        }
        // While frames are in flight waiting for VBlank, pre-upload newly
        // committed full-frame SHM wallpapers into idle ring slots so they
        // stay off the post-VBlank critical path.
        let began = self.stopwatch();
        self.preupload_wallpapers();
        self.note_if_long(began, "wallpaper-uploaded");
    }

    // --- model <-> surfaces ------------------------------------------------

    /// The one entry point for user actions, whatever their origin.
    pub fn apply(&mut self, command: &Command) -> Result<Outcome, CommandError> {
        self.apply_together(std::slice::from_ref(command)).map_err(|(_, e)| e)
    }

    /// Several of them as one change, or none if one is impossible.
    pub fn apply_together(
        &mut self,
        commands: &[Command],
    ) -> Result<Outcome, (usize, CommandError)> {
        let began = self.stopwatch();
        let outcome = self.model.apply_all(commands)?;
        if outcome == Outcome::Changed {
            self.resizing = commands
                .iter()
                .all(|c| matches!(c, Command::Resize { .. } | Command::MoveEdge { .. }));
            self.sync();
            self.note(began, || json!({ "event": "commands", "commands": commands }));
        }
        Ok(outcome)
    }

    /// Makes surfaces, focus and the screen match the model.
    pub fn sync(&mut self) {
        let mut placements = self.model.placements();
        for place in &mut placements {
            let resizing = self.is_resizing(place.window_id);
            let Some(mapped) = self.windows.get_mut(&place.window_id) else { continue };
            let floats = place.kind == WindowKind::Floating;
            let asked = place.rect;
            mapped.own_size.take_if(|o| !floats || !resizing && o.size == (asked.w, asked.h));
            if let Some(own) = &mut mapped.own_size {
                own.asked = asked;
                place.rect = asked.resized(own.size.0, own.size.1, &mapped.anchor);
            }
        }
        self.plan_animations(&placements);
        self.stack = placements.iter().map(|p| p.window_id).collect();
        self.events_dirty = true;
        let focused = self.model.focused();
        if let Some(id) = focused {
            self.urgent.remove(&id);
        }

        for place in &placements {
            let tabs = self.model.tabs_of(place.window_id).map(|t| t.windows.clone());
            self.put(place, tabs.unwrap_or_default());
        }
        for (id, mapped) in &mut self.windows {
            mapped.visible = placements.iter().any(|p| p.window_id == *id);
            mapped.window.set_activated(focused == Some(*id));
            if let Some(toplevel) = mapped.window.toplevel() {
                let c = mapped.asked_content();
                set_pending(toplevel, Some((c.w, c.h)), mapped.kind);
                if toplevel.send_pending_configure().is_some() {
                    let differs = mapped.window.geometry().size != (c.w, c.h).into();
                    mapped.asked_at = differs.then(Instant::now);
                }
            }
        }

        self.update_window_outputs();
        self.update_idle_inhibition();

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
    /// Records where a window is, or would be.
    pub fn put(&mut self, place: &Placement, tabs: Vec<WindowId>) {
        let style = &self.settings.current;
        let Some(mapped) = self.windows.get_mut(&place.window_id) else {
            return;
        };
        (mapped.rect, mapped.kind) = (place.rect, place.kind);
        mapped.output = place.output_id;
        mapped.border_width = mapped.look.border_for(place.kind, style.border_width);
        mapped.tabs = if place.kind == WindowKind::Tiled { tabs } else { Vec::new() };
        mapped.tab_bar = if mapped.tabs.is_empty() { 0 } else { style.tab_bar_height };
    }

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

    /// Whether a commit to this toplevel cannot change any picture: its
    /// window is on no screen and nobody waits to capture it. What brings a
    /// window into sight asks for a frame itself.
    pub fn is_out_of_sight(&self, surface: &WlSurface) -> bool {
        let Some(id) = self.window_id(surface) else {
            return false;
        };
        !self.windows[&id].visible
            && self.slide.as_ref().is_none_or(|s| !s.guests.contains(&id))
            && self.captures.iter().all(|c| !c.is_waiting())
    }

    pub fn window_id(&self, surface: &WlSurface) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, m)| m.window.toplevel().is_some_and(|t| t.wl_surface() == surface))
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
            let host = self.host_for(toplevel, &rules);
            let id = host.and_then(|h| trial.add_swallowing(h));
            let id = id.unwrap_or_else(|| trial.add_window());
            if let Some(workspace) = rules.workspace {
                trial.assign(id, workspace);
                // Its size there, not whether it is visible, is the question.
                let _ = trial.apply(&Command::SelectWorkspace { workspace });
            }
            if zoom.is_some() && trial.focused() == Some(id) {
                trial.set_zoom(id, zoom);
            }
            if let Some(place) = trial.placement(id) {
                let usual = self.settings.current.border_width;
                let border = Look::new(&rules).border_for(place.kind, usual);
                let c = place.rect.inset(border);
                set_pending(toplevel, Some((c.w, c.h)), place.kind);
            }
        }
        toplevel.send_configure();
    }

    fn map(&mut self, UnmappedWindow { window, zoom }: UnmappedWindow) {
        let began = self.stopwatch();
        window.on_commit();
        let rules = window.toplevel().map(|t| self.rules_for(t)).unwrap_or_default();
        let zoom = zoom.or(zoom_of(&rules));
        let usual = self.settings.current.border_width;
        let border = 2 * Look::new(&rules).border_for(WindowKind::Floating, usual);
        let dialog =
            window.toplevel().filter(|t| rules.floating.unwrap_or_else(|| wants_floating(t)));
        let id = if let Some(toplevel) = dialog {
            let size = rules.size.unwrap_or_else(|| window.geometry().size.into());
            let parent = toplevel.parent().and_then(|p| self.window_id(&p));
            self.model.add_floating(size.0 + border, size.1 + border, parent)
        } else {
            let host = window.toplevel().and_then(|t| self.host_for(t, &rules));
            if host.is_some() && self.drag.as_ref().map(|d| d.window) == host {
                self.cancel_drag();
            }
            let id = host.and_then(|h| self.model.add_swallowing(h));
            id.unwrap_or_else(|| self.model.add_window())
        };
        if let Some(workspace) = rules.workspace {
            self.model.assign(id, workspace);
        }
        // Not if it was put behind someone else's fullscreen window.
        if zoom.is_some() && self.model.focused() == Some(id) {
            self.model.set_zoom(id, zoom);
        }
        if rules.sticky == Some(true) {
            self.model.set_sticky(id, true);
        }
        tracing::info!(id = id.0, "window mapped");
        let (app_id, title) = window.toplevel().map(identity).unwrap_or_default();
        let opened = json!({ "event": "window-opened", "window_id": id, "app_id": app_id });
        let listed = self
            .foreign_toplevel_state
            .new_toplevel::<State>(title.unwrap_or_default(), app_id.unwrap_or_default());
        listed.user_data().insert_if_missing(|| id);
        let mapped = MappedWindow {
            window,
            rect: Rect::default(),
            kind: WindowKind::Tiled,
            output: self.model.focused_output(),
            border_width: 0,
            tabs: Vec::new(),
            tab_bar: 0,
            tab_buffers: Vec::new(),
            anchor: Vec::new(),
            own_size: None,
            asked_at: None,
            visible: false,
            border: Default::default(),
            ring: Frame::default(),
            shadow: Frame::default(),
            shade: Frame::default(),
            look: Look::new(&rules),
            backdrop: Id::new(),
            motion: None,
            shift: 0,
            drawn: Drawn::default(),
            fresh: true,
            listed,
        };
        self.windows.insert(id, mapped);
        self.sync();
        self.note(began, || opened);
    }

    /// Looks up the rules again after they may have changed. Only what can
    /// be seen changes; windows stay where they are.
    pub fn refresh_looks(&mut self) {
        self.blur_version.increment();
        let look = |m: &MappedWindow| m.window.toplevel().map(|t| Look::new(&self.rules_for(t)));
        let looks: Vec<_> =
            self.windows.iter().filter_map(|(id, m)| Some((*id, look(m)?))).collect();
        for (id, look) in looks {
            if let Some(mapped) = self.windows.get_mut(&id) {
                mapped.look = look;
            }
        }
    }

    /// Passes a changed title or app id on to taskbars.
    pub fn identity_changed(&mut self, toplevel: &ToplevelSurface) {
        self.events_dirty = true;
        let id = self.window_id(toplevel.wl_surface());
        if let Some(mapped) = id.and_then(|id| self.windows.get(&id)) {
            let (app_id, title) = identity(toplevel);
            mapped.listed.send_title(&title.unwrap_or_default());
            mapped.listed.send_app_id(&app_id.unwrap_or_default());
            mapped.listed.send_done();
        }
    }

    pub fn rules_for(&self, toplevel: &ToplevelSurface) -> RuleEffect {
        let (app_id, title) = identity(toplevel);
        let text = Option::unwrap_or_default;
        self.settings.current.rules_for(&text(app_id), &text(title))
    }

    /// A floating client may refuse the size it was given, or change size on
    /// its own. Once it has seen our latest request, its answer is final. Not
    /// while the pointer resizes it: then that alone decides what to ask for.
    pub fn adopt_client_size(&mut self, id: WindowId) {
        let resizing = self.is_resizing(id);
        let Some(mapped) = self.windows.get_mut(&id) else { return };
        if mapped.kind != WindowKind::Floating {
            return;
        }
        let Some(toplevel) = mapped.window.toplevel() else {
            return;
        };
        let acked = toplevel.with_committed_state(|s| s.and_then(|s| s.size));
        let actual = mapped.window.geometry().size;
        let asked = mapped.asked_content();
        let border = 2 * mapped.border_width;
        let (w, h) = (actual.w + border, actual.h + border);
        let changed = if !resizing && acked == Some((asked.w, asked.h).into()) {
            let own = mapped.own_size.take();
            let had_own = own.is_some();
            let answers = mapped.asked_at.take().is_some_and(|at| at.elapsed() < ANSWER);
            let centered = mapped.look.keep_centered;
            let resized = if centered && !answers {
                if let Some(OwnSize { size: (w, h), .. }) = own {
                    // From where it was seen.
                    self.model.float_resized(id, w, h, &mapped.anchor);
                }
                self.model.float_resized_centered(id, w, h)
            } else {
                self.model.float_resized(id, w, h, &mapped.anchor)
            };
            if centered {
                mapped.anchor.clear();
            }
            resized || had_own
        } else if let Some(own) = &mut mapped.own_size {
            std::mem::replace(&mut own.size, (w, h)) != (w, h)
        } else {
            false
        };
        if changed {
            // The client has this size already.
            self.snap = true;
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
        let began = self.stopwatch();
        let mapped = self.windows.remove(&id)?;
        let app_id = mapped.window.toplevel().and_then(|t| identity(t).0);
        self.fade_out(id, &mapped);
        self.model.remove_window(id);
        self.urgent.remove(&id);
        self.foreign_toplevel_state.remove_toplevel(&mapped.listed);
        if self.drag.as_ref().is_some_and(|d| d.window == id) {
            self.cancel_drag();
        }
        tracing::info!(id = id.0, "window unmapped");
        self.sync();
        self.note(began, || json!({ "event": "window-closed", "window_id": id, "app_id": app_id }));
        Some(mapped)
    }

    /// The surface under a point, with that surface's global position.
    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.lock.is_active() {
            let screen = self.screen_at(pos)?;
            let surface = screen.live_lock_surface()?;
            let origin = screen.output.current_location();
            let at = pos - origin.to_f64();
            let kind = WindowSurfaceType::ALL;
            let (surface, offset) = under_from_surface_tree(surface, at, (0, 0), kind)?;
            return Some((surface, (offset + origin).to_f64()));
        }
        let hit = |m: &MappedWindow, kind| {
            let origin = m.surface_origin();
            m.window
                .surface_under(pos - origin.to_f64(), kind)
                .map(|(surface, offset)| (surface, (offset + origin).to_f64()))
        };
        let screen = self.screen_at(pos)?;
        let layer = |above| self.layer_under(above, pos).map(|(_, surface, at)| (surface, at));
        // Popups may reach over neighbouring windows, so they come first.
        let top_down = || self.stack_on(screen).rev().map(|(_, m)| m);
        let has_popups = |m: &&MappedWindow| {
            let toplevel = m.window.toplevel();
            toplevel
                .is_some_and(|t| PopupManager::popups_for_surface(t.wl_surface()).next().is_some())
        };
        let popup = top_down().filter(has_popups).find_map(|m| hit(m, WindowSurfaceType::POPUP));
        if let Some(found) = popup.or_else(|| layer(true)) {
            return Some(found);
        }
        let Some(mapped) = top_down().find(|m| m.rect.contains(pos.x, pos.y)) else {
            return layer(false);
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
        if self.layer_under(true, pos).is_some() {
            return None;
        }
        let mut stack = self.stack_on(self.screen_at(pos)?).rev();
        stack.find(|(_, m)| m.rect.contains(pos.x, pos.y)).map(|(id, _)| id)
    }

    // --- child processes ---------------------------------------------------

    /// Starts a client on this instance's sockets. Our own environment is
    /// never modified, so nothing leaks to or from the host session.
    pub fn spawn(&mut self, program: &str, args: &[String]) {
        let command = self.prepare(program, args);
        if let Err(e) = self.launch(command) {
            tracing::error!("cannot start '{program}': {e}");
        }
    }

    /// A program with the environment of this session.
    pub fn prepare(&self, program: &str, args: &[String]) -> Process {
        let mut command = Process::new(program);
        command.args(args);
        for (name, value) in self.environment() {
            command.env(name, value);
        }
        command
    }

    /// Variables that direct a program to this session.
    pub fn environment(&self) -> Vec<(String, OsString)> {
        let mut out: Vec<(String, OsString)> = vec![
            ("XDG_CURRENT_DESKTOP".into(), "laikawm".into()),
            ("XDG_SESSION_DESKTOP".into(), "laikawm".into()),
            ("XDG_SESSION_TYPE".into(), "wayland".into()),
            ("XCURSOR_THEME".into(), self.cursors.theme_name.clone().into()),
            ("XCURSOR_SIZE".into(), self.cursors.size.to_string().into()),
        ];
        if let Some(x) = &self.xwayland {
            out.push(("DISPLAY".into(), x.display().into()));
        }
        // So that key bindings and scripts find laikactl, installed or not.
        let own_dir = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf()));
        if let Some(dir) = own_dir {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let dirs: Vec<_> = std::env::split_paths(&path).chain([dir]).collect();
            if let Ok(path) = std::env::join_paths(dirs) {
                out.push(("PATH".into(), path));
            }
        }
        // Last, so that the user's own settings win.
        let own = &self.settings.current.environment;
        out.extend(own.iter().map(|(name, value)| (name.clone(), value.into())));
        out
    }

    /// Tells programs that D-Bus starts, such as portals, about this session.
    /// Never done when nested: it would redirect the host's.
    pub fn export_environment(&mut self) {
        let mut names = vec!["WAYLAND_DISPLAY".to_string(), wm_ipc::SOCKET_ENV.to_string()];
        names.extend(self.environment().into_iter().map(|(name, _)| name));
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            tracing::warn!("no session bus: notifications and screen sharing will not work");
            return;
        }
        self.spawn("dbus-update-activation-environment", &names);
    }

    /// Starts a prepared program on our sockets; returns its process id.
    pub fn launch(&mut self, command: Process) -> std::io::Result<u32> {
        self.launch_with_input(command, String::new())
    }

    /// Like `launch`, with something to read on standard input.
    pub fn launch_with_input(
        &mut self,
        mut command: Process,
        input: String,
    ) -> std::io::Result<u32> {
        command.env("WAYLAND_DISPLAY", &self.socket_name);
        command.env(wm_ipc::SOCKET_ENV, &self.ipc_path);
        // Another session's servers must not be used silently.
        if !command.get_envs().any(|(name, _)| name == "DISPLAY") {
            command.env_remove("DISPLAY");
        }
        command.env_remove("SWAYSOCK").env_remove("I3SOCK");
        // We block the signals that the event loop reads, and children would
        // inherit that: a terminal could not tell that its shell has ended.
        let unblock = || SigSet::empty().thread_set_mask().map_err(Into::into);
        // SAFETY: only makes one async-signal-safe system call.
        unsafe { command.pre_exec(unblock) };
        command.stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() });
        let mut child = command.spawn()?;
        if let Some(mut pipe) = child.stdin.take() {
            // Fits the pipe's buffer, or is cut off: never wait for a reader.
            rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK)?;
            let _ = pipe.write_all(input.as_bytes());
        }
        let pid = child.id();
        self.children.push(child);
        Ok(pid)
    }

    pub fn is_running(&self, pid: u32) -> bool {
        self.children.iter().any(|child| child.id() == pid)
    }

    pub fn reap_children(&mut self) {
        let mut ended = Vec::new();
        self.children.retain_mut(|child| {
            let running = matches!(child.try_wait(), Ok(None));
            if !running {
                ended.push(child.id());
            }
            running
        });
        for pid in ended {
            self.xwayland_exited(pid);
        }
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
    /// It connected through a sandbox's restricted socket.
    pub sandboxed: bool,
}

impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}
