//! Runs laikawm on the display hardware: DRM/KMS, libinput and libseat.
//!
//! One GPU drives everything. Each output has its own redraw cycle, paced by
//! its page flips; an output nothing changes on is left alone.

use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use smithay::{
    backend::{
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, NodeType,
            VrrSupport,
            compositor::{FrameFlags, PrimaryPlaneElement},
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
        },
        egl::{EGLContext, EGLDevice, EGLDisplay, context::ContextPriority},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            Color32F,
            element::{RenderElement, RenderElementStates},
            gles::GlesRenderer,
            sync::SyncPoint,
        },
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu},
    },
    desktop::utils::OutputPresentationFeedback,
    output::{Mode, Output, PhysicalProperties},
    reexports::{
        calloop::{
            LoopHandle,
            timer::{TimeoutAction, Timer},
        },
        drm::control::{Device as _, Mode as DrmMode, ModeTypeFlags, connector, crtc},
        input::{AccelProfile, Device as InputDevice, DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
    },
    utils::{DeviceFd, Transform},
    wayland::presentation::Refresh,
};
use smithay_drm_extras::{display_info, drm_scanner::DrmScanner};
use wm_config::{OutputConfig, Pointer};

use wm_core::OutputId;

use crate::{
    flights::{Flight, Flights},
    outputs::{Identity, Screen},
    render::OutputElement,
    state::State,
};

/// 10-bit formats would leave client buffers of the common 8-bit formats
/// ineligible for direct scanout.
const COLOR_FORMATS: [Fourcc; 2] = [Fourcc::Xrgb8888, Fourcc::Argb8888];
const DEEP_FORMATS: [Fourcc; 4] =
    [Fourcc::Xrgb2101010, Fourcc::Xbgr2101010, Fourcc::Argb2101010, Fourcc::Abgr2101010];
/// Pause before trying again after the hardware refused a frame.
const RETRY: Duration = Duration::from_millis(100);

type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;
type Feedback = Option<OutputPresentationFeedback>;
type Manager = DrmOutputManager<Allocator, Exporter, Feedback, DrmDeviceFd>;

pub struct Native {
    pub renderer: GlesRenderer,
    session: LibSeatSession,
    libinput: Libinput,
    devices: Vec<InputDevice>,
    // Outputs must go before the manager they belong to.
    monitors: HashMap<crtc::Handle, Monitor>,
    manager: Manager,
    scanner: DrmScanner,
    /// Whether our virtual terminal is the one in front.
    active: bool,
    /// Whether the background differs by nothing anyone could see. A different
    /// one is what makes Smithay draw everything again.
    nudged: bool,
    pub powered: bool,
}

/// An output that is being driven.
struct Monitor {
    name: String,
    connector: connector::Handle,
    mode: DrmMode,
    drm: DrmOutput<Allocator, Exporter, Feedback, DrmDeviceFd>,
    /// Something changed since the last frame.
    wanted: bool,
    /// Frames on their way to the screen.
    flights: Flights,
    /// A timer will answer frame callbacks, as no page flip is going to.
    pacing: bool,
}

/// The same color in any format, but not equal.
fn nudge(color: Color32F) -> Color32F {
    let [r, g, b, a] = color.components();
    Color32F::new(r, g, if b > 0.5 { b - 1e-6 } else { b + 1e-6 }, a)
}

/// What came of drawing a frame.
struct Rendered {
    unchanged: bool,
    states: RenderElementStates,
    direct_scanout: bool,
    hardware_cursor: bool,
    /// How long the GPU was waited for.
    fence: Duration,
    /// Reached when the GPU is done.
    drawn: SyncPoint,
}

impl Monitor {
    /// The time between two refreshes.
    fn refresh(&self) -> Duration {
        Duration::from_secs_f64(1000.0 / mode_of(self.mode).refresh.max(1000) as f64)
    }

    fn render<E: RenderElement<GlesRenderer>>(
        &mut self,
        renderer: &mut GlesRenderer,
        elements: &[E],
        background: Color32F,
    ) -> Result<Rendered> {
        let flags =
            FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT | FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT;
        let frame = self
            .drm
            .render_frame(renderer, elements, background, flags)
            .map_err(|e| anyhow!("render: {e}"))?;
        let direct_scanout = matches!(frame.primary_element, PrimaryPlaneElement::Element(_));
        let hardware_cursor = frame.cursor_element.is_some();
        // Displays that take no fence must not see a half-finished image.
        let mut fence = Duration::ZERO;
        if frame.needs_sync()
            && let PrimaryPlaneElement::Swapchain(element) = &frame.primary_element
        {
            let began = Instant::now();
            let _ = element.sync.wait();
            fence = began.elapsed();
        }
        let drawn = match &frame.primary_element {
            PrimaryPlaneElement::Swapchain(element) => element.sync.clone(),
            PrimaryPlaneElement::Element(_) => SyncPoint::signaled(),
        };
        let (unchanged, states) = (frame.is_empty, frame.states);
        Ok(Rendered { unchanged, states, direct_scanout, hardware_cursor, fence, drawn })
    }
}

/// Opens the seat, the GPU and the input devices. Outputs come up later, in
/// [`State::scan_outputs`].
pub fn init(handle: &LoopHandle<'static, State>) -> Result<Native> {
    let (mut session, notifier) = LibSeatSession::new().map_err(|e| {
        anyhow!("cannot take over the seat ({e}); start laikawm from a text console")
    })?;
    let seat = session.seat();
    let path = match std::env::var_os("LAIKAWM_DRM_DEVICE") {
        Some(path) => path.into(),
        None => primary_gpu(&seat)?
            .or_else(|| all_gpus(&seat).ok()?.into_iter().next())
            .context("no GPU found")?,
    };
    // Mode setting needs the primary node, whichever one was named.
    let node = DrmNode::from_path(&path).with_context(|| format!("{}", path.display()))?;
    let node = node.node_with_type(NodeType::Primary).and_then(Result::ok).unwrap_or(node);
    let path = node.dev_path().unwrap_or(path);
    tracing::info!("using {}", path.display());

    let (manager, renderer) = open_gpu(&mut session, handle, &path)?;

    let mut libinput =
        Libinput::new_with_udev::<LibinputSessionInterface<_>>(session.clone().into());
    libinput.udev_assign_seat(&seat).map_err(|()| anyhow!("libinput: no seat '{seat}'"))?;
    handle
        .insert_source(LibinputInputBackend::new(libinput.clone()), |event, _, state| {
            match &event {
                InputEvent::DeviceAdded { device } => state.input_device_added(device.clone()),
                InputEvent::DeviceRemoved { device } => {
                    if let Some(native) = state.backend.native() {
                        native.devices.retain(|d| d != device);
                    }
                }
                _ => {}
            }
            state.process_input(event);
        })
        .map_err(|e| anyhow!("input source: {e}"))?;
    handle
        .insert_source(notifier, |event, _, state| match event {
            SessionEvent::PauseSession => state.session_paused(),
            SessionEvent::ActivateSession => state.session_resumed(),
        })
        .map_err(|e| anyhow!("session source: {e}"))?;
    let udev = UdevBackend::new(&seat).context("udev")?;
    let device_id = node.dev_id();
    handle
        .insert_source(udev, move |event, _, state| match event {
            // Connectors changed: plugged in, unplugged, or a dock did both.
            UdevEvent::Changed { device_id: id } if id == device_id => state.scan_outputs(),
            UdevEvent::Removed { device_id: id } if id == device_id => {
                tracing::error!("the GPU is gone");
            }
            _ => {}
        })
        .map_err(|e| anyhow!("udev source: {e}"))?;

    Ok(Native {
        renderer,
        active: session.is_active(),
        session,
        libinput,
        devices: Vec::new(),
        monitors: HashMap::new(),
        manager,
        scanner: DrmScanner::new(),
        powered: true,
        nudged: false,
    })
}

fn open_gpu(
    session: &mut LibSeatSession,
    handle: &LoopHandle<'static, State>,
    path: &Path,
) -> Result<(Manager, GlesRenderer)> {
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
    let fd = session.open(path, flags).map_err(|e| anyhow!("opening the GPU: {e}"))?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    // Start from a clean slate, whatever the console or another compositor
    // left behind.
    let (drm, notifier) = DrmDevice::new(fd.clone(), true).context("DRM")?;
    let gbm = GbmDevice::new(fd).context("GBM")?;
    // SAFETY: the display keeps its own reference to the GBM device.
    let display = unsafe { EGLDisplay::new(gbm.clone()) }.context("EGL")?;
    let device = EGLDevice::device_for_display(&display).context("EGL device")?;
    if device.is_software() {
        bail!("{} has no hardware acceleration", path.display());
    }
    let render_node = device.try_get_render_node().ok().flatten();
    let context =
        EGLContext::new_with_priority(&display, ContextPriority::High).context("EGL context")?;
    // SAFETY: the context is current nowhere else; only the renderer uses it.
    let renderer = unsafe { GlesRenderer::new(context) }.context("OpenGL ES")?;
    handle
        .insert_source(notifier, |event, metadata, state| match event {
            DrmEvent::VBlank(crtc) => state.page_flipped(crtc, metadata.take()),
            DrmEvent::Error(e) => tracing::error!("DRM: {e}"),
        })
        .map_err(|e| anyhow!("DRM source: {e}"))?;
    let usage = GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT;
    let formats = renderer.egl_context().dmabuf_render_formats().clone();
    let manager = DrmOutputManager::new(
        drm,
        GbmAllocator::new(gbm.clone(), usage),
        GbmFramebufferExporter::new(gbm.clone(), render_node.into()),
        Some(gbm),
        COLOR_FORMATS,
        formats,
    );
    Ok((manager, renderer))
}

impl Native {
    pub fn is_showing(&self) -> bool {
        self.active && self.powered
    }

    /// Outputs currently waiting on a page flip with another frame already wanted.
    pub fn outputs_pending_preupload(&self, screens: &[Screen]) -> Vec<OutputId> {
        screens
            .iter()
            .filter(|screen| {
                let name = screen.output.name();
                self.monitors.values().any(|m| m.name == name && m.flights.any() && m.wanted)
            })
            .map(|screen| screen.id)
            .collect()
    }

    pub fn queue_redraw(&mut self) {
        for monitor in self.monitors.values_mut() {
            monitor.wanted = true;
        }
    }

    /// Draws everything again, whether it seems to have changed or not.
    pub fn redraw_fully(&mut self) {
        // New buffers would do it too, but take several milliseconds each.
        self.nudged = !self.nudged;
        for monitor in self.monitors.values_mut() {
            monitor.wanted = true;
        }
    }

    pub fn change_vt(&mut self, number: i32) {
        if let Err(e) = self.session.change_vt(number) {
            tracing::warn!("switching to virtual terminal {number}: {e}");
        }
    }

    /// The GPU's explicit-synchronisation capable handle.
    pub fn drm_fd(&self) -> DrmDeviceFd {
        self.manager.device().device_fd().clone()
    }

    /// Lights Caps Lock and friends on every keyboard.
    pub fn set_leds(&mut self, leds: smithay::input::keyboard::LedState) {
        for device in &mut self.devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(leds.into());
            }
        }
    }

    fn crtc_of(&self, output: &str) -> Option<crtc::Handle> {
        self.monitors.iter().find(|(_, m)| m.name == output).map(|(crtc, _)| *crtc)
    }

    /// How many entries each of an output's gamma tables has.
    pub fn gamma_size(&self, output: &str) -> Option<u32> {
        let info = self.drm_fd().get_crtc(self.crtc_of(output)?).ok()?;
        Some(info.gamma_length())
    }

    /// Sets the red, green and blue tables, given one after the other.
    pub fn set_gamma(&self, output: &str, table: &[u16]) -> std::io::Result<()> {
        let Some(crtc) = self.crtc_of(output) else {
            return Ok(());
        };
        let size = table.len() / 3;
        let (red, rest) = table.split_at(size);
        let (green, blue) = rest.split_at(size);
        self.drm_fd().set_gamma(crtc, red, green, blue)
    }

    /// The display, its connector and pipe, if there is just one.
    pub fn only_display(&self) -> Result<(DrmDeviceFd, connector::Handle, crtc::Handle)> {
        let mut all = self.monitors.iter();
        let (Some((crtc, monitor)), None) = (all.next(), all.next()) else {
            bail!("only with a single display");
        };
        if !self.manager.device().is_atomic() {
            bail!("the driver is too old");
        }
        Ok((self.drm_fd(), monitor.connector, *crtc))
    }

    /// Draws a display's frames with 10 bits a color, or with 8 as usual.
    pub fn deep_color(&mut self, crtc: crtc::Handle, deep: bool) -> Result<String> {
        let codes: &[Fourcc] = if deep { &DEEP_FORMATS } else { &COLOR_FORMATS };
        let formats = self.renderer.egl_context().dmabuf_render_formats().clone();
        let allocator = self.manager.allocator().clone();
        let monitor = self.monitors.get(&crtc).context("no such display")?;
        let mut why = anyhow!("the GPU cannot draw in such a format");
        for code in codes {
            let modifiers: Vec<_> =
                formats.iter().filter(|f| f.code == *code).map(|f| f.modifier).collect();
            if modifiers.is_empty() {
                continue;
            }
            let allocator = allocator.clone();
            match monitor.drm.with_compositor(|c| c.set_format(allocator, *code, modifiers)) {
                Ok(()) => return Ok(code.to_string()),
                Err(e) => why = anyhow!("{code}: {e}"),
            }
        }
        Err(why)
    }

    fn monitor_named(&mut self, name: &str) -> Option<&mut Monitor> {
        self.monitors.values_mut().find(|m| m.name == name)
    }
}

/// Applies settings to a device. Settings it lacks are skipped.
fn configure_device(device: &mut InputDevice, touchpad: &Pointer, mouse: &Pointer) {
    if !device.has_capability(DeviceCapability::Pointer) {
        return;
    }
    // As libinput's own tools do: only touchpads can tap.
    let is_touchpad = device.config_tap_finger_count() > 0;
    let want = if is_touchpad { touchpad } else { mouse };
    let default_scroll = device.config_scroll_default_natural_scroll_enabled();
    let _ = device
        .config_scroll_set_natural_scroll_enabled(want.natural_scroll.unwrap_or(default_scroll));
    let default_middle = device.config_middle_emulation_default_enabled();
    let _ =
        device.config_middle_emulation_set_enabled(want.middle_emulation.unwrap_or(default_middle));
    let default_left = device.config_left_handed_default();
    let _ = device.config_left_handed_set(want.left_handed.unwrap_or(default_left));
    let default_speed = device.config_accel_default_speed();
    let _ = device.config_accel_set_speed(want.accel_speed.unwrap_or(default_speed));
    let profile = match want.flat {
        Some(true) => Some(AccelProfile::Flat),
        Some(false) => Some(AccelProfile::Adaptive),
        None => device.config_accel_default_profile(),
    };
    if let Some(profile) = profile {
        let _ = device.config_accel_set_profile(profile);
    }
    if is_touchpad {
        let default_tap = device.config_tap_default_enabled();
        let _ = device.config_tap_set_enabled(want.tap.unwrap_or(default_tap));
        let default_drag = device.config_tap_default_drag_enabled();
        let _ = device.config_tap_set_drag_enabled(want.tap_drag.unwrap_or(default_drag));
        let default_dwt = device.config_dwt_default_enabled();
        let _ = device.config_dwt_set_enabled(want.disable_while_typing.unwrap_or(default_dwt));
    }
}

fn mode_of(mode: DrmMode) -> Mode {
    Mode::from(mode)
}

/// The mode a configuration asks for, or else the display's preferred one.
fn choose_mode(connector: &connector::Info, config: Option<&OutputConfig>) -> Option<DrmMode> {
    let modes = connector.modes();
    if let Some((w, h, refresh)) = config.and_then(|c| c.mode) {
        let fitting = modes.iter().filter(|m| mode_of(**m).size == (w, h).into());
        let found = match refresh {
            Some(hz) => fitting.min_by_key(|m| (mode_of(**m).refresh - (hz * 1000.0) as i32).abs()),
            None => fitting.max_by_key(|m| mode_of(**m).refresh),
        };
        if let Some(mode) = found {
            return Some(*mode);
        }
        tracing::warn!("no mode {w}x{h}; using the preferred one");
    }
    let preferred = modes.iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED));
    preferred.or(modes.first()).copied()
}

fn transform_of(degrees: u32) -> Transform {
    match degrees {
        90 => Transform::_90,
        180 => Transform::_180,
        270 => Transform::_270,
        _ => Transform::Normal,
    }
}

/// 2 for panels so dense that everything would be tiny otherwise.
fn default_scale(mode: Mode, physical_mm: (u32, u32)) -> f64 {
    let dense = physical_mm.0 > 0 && mode.size.w as f64 / physical_mm.0 as f64 * 25.4 > 192.0;
    if dense { 2.0 } else { 1.0 }
}

impl State {
    fn output_config(&self, name: &str, identity: &Identity) -> Option<&OutputConfig> {
        let full = format!("{} {} {}", identity.make, identity.model, identity.serial);
        let outputs = &self.settings.current.outputs;
        // The connector is the more specific way to put it.
        outputs.iter().find(|o| o.name == name).or(outputs.iter().find(|o| o.name == full))
    }

    /// Brings outputs in line with what is plugged in and configured.
    pub fn scan_outputs(&mut self) {
        let Some(native) = self.backend.native().filter(|n| n.active) else {
            return;
        };
        let device = native.manager.device();
        if let Err(e) = native.scanner.scan_connectors(device) {
            tracing::warn!("looking for displays: {e}");
            return;
        }
        let connected: Vec<_> = native
            .scanner
            .crtcs()
            .filter(|(info, _)| info.state() == connector::State::Connected)
            .map(|(info, crtc)| (info.clone(), crtc))
            .collect();

        let mut wanted = Vec::new();
        for (info, crtc) in connected {
            let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
            let display = self
                .backend
                .native()
                .and_then(|n| display_info::for_connector(n.manager.device(), info.handle()));
            let text = |s: Option<String>| s.unwrap_or_else(|| "Unknown".into());
            let identity = Identity {
                make: text(display.as_ref().and_then(|d| d.make())),
                model: text(display.as_ref().and_then(|d| d.model())),
                serial: text(display.as_ref().and_then(|d| d.serial())),
                size_mm: info.size().unwrap_or_default(),
                subpixel: info.subpixel().into(),
            };
            let config = self.output_config(&name, &identity).cloned();
            if config.as_ref().is_some_and(|c| !c.enabled) {
                continue;
            }
            match choose_mode(&info, config.as_ref()) {
                Some(mode) => wanted.push((name, info, crtc, identity, config, mode)),
                None => tracing::warn!("{name} offers no display modes"),
            }
        }

        // Take down what is gone, disabled or moved to another pipe.
        let Some(native) = self.backend.native() else {
            return;
        };
        let stale: Vec<_> = native
            .monitors
            .iter()
            .filter(|(crtc, m)| {
                !wanted.iter().any(|w| w.2 == **crtc && w.1.handle() == m.connector)
            })
            .map(|(crtc, m)| (*crtc, m.name.clone()))
            .collect();
        // Switching to HDR itself is announced like a change of displays.
        let as_before = stale.is_empty()
            && wanted.iter().all(|w| native.monitors.get(&w.2).is_some_and(|m| m.mode == w.5));
        if !as_before && self.hdr_is_on() {
            self.end_trial();
        }
        for (crtc, name) in stale {
            if let Some(native) = self.backend.native() {
                native.monitors.remove(&crtc);
            }
            if let Some(id) = self.screens.iter().find(|s| s.output.name() == name).map(|s| s.id) {
                self.disconnect_output(id);
            }
        }

        // Displays without a configured position line up to the right.
        let mut next_x = 0;
        wanted.sort_by_key(|w| w.4.as_ref().and_then(|c| c.position).is_none());
        for (name, info, crtc, identity, config, mode) in wanted {
            let wl_mode = mode_of(mode);
            let scale = config.as_ref().and_then(|c| c.scale);
            let scale = scale.unwrap_or_else(|| default_scale(wl_mode, identity.size_mm));
            let transform = transform_of(config.as_ref().map_or(0, |c| c.rotation));
            let at = config.as_ref().and_then(|c| c.position).unwrap_or((next_x, 0));
            let known = self.screens.iter().find(|s| s.output.name() == name).map(|s| s.id);
            match known {
                Some(id) => self.configure_output(id, wl_mode, scale, transform, at),
                None => self.connect_output(&name, identity, wl_mode, scale, transform, at),
            }
            let Some(screen) = self.screens.iter().find(|s| s.output.name() == name) else {
                continue;
            };
            next_x = next_x.max(screen.rect().x + screen.rect().w);
            let (id, output) = (screen.id, screen.output.clone());
            let vrr = config.as_ref().is_some_and(|c| c.vrr);
            if let Err(e) = self.drive(name.clone(), &info, crtc, mode, &output, vrr) {
                tracing::error!("cannot use {name}: {e:#}");
                self.disconnect_output(id);
            }
        }
        self.outputs_changed();
        self.night.forget_given();
        self.queue_redraw();
    }

    /// Starts showing frames on a display, or changes its mode.
    fn drive(
        &mut self,
        name: String,
        info: &connector::Info,
        crtc: crtc::Handle,
        mode: DrmMode,
        output: &Output,
        vrr: bool,
    ) -> Result<()> {
        let Some(native) = self.backend.native() else {
            bail!("not running on hardware");
        };
        let blank = DrmOutputRenderElements::<GlesRenderer, OutputElement>::default();
        if let Some(monitor) = native.monitors.get_mut(&crtc) {
            if monitor.mode != mode {
                monitor
                    .drm
                    .use_mode(mode, &mut native.renderer, &blank)
                    .map_err(|e| anyhow!("changing the mode: {e}"))?;
                monitor.mode = mode;
            }
            monitor.drm.reset_buffers();
        } else {
            let drm = native
                .manager
                .lock()
                .initialize_output(
                    crtc,
                    mode,
                    &[info.handle()],
                    output,
                    None,
                    &mut native.renderer,
                    &blank,
                )
                .map_err(|e| anyhow!("{e}"))?;
            let monitor = Monitor {
                name,
                connector: info.handle(),
                mode,
                drm,
                wanted: true,
                flights: Flights::default(),
                pacing: false,
            };
            native.monitors.insert(crtc, monitor);
            crate::hdr::clean(&native.drm_fd(), info.handle());
        }
        let Some(monitor) = native.monitors.get_mut(&crtc) else {
            return Ok(());
        };
        let result = monitor.drm.with_compositor(|c| {
            let supported = c.vrr_supported(info.handle())?;
            if vrr && supported == VrrSupport::NotSupported {
                tracing::warn!("this display has no variable refresh rate");
            }
            c.use_vrr(vrr && supported != VrrSupport::NotSupported)
        });
        if let Err(e) = result
            && vrr
        {
            tracing::warn!("variable refresh rate: {e}");
        }
        Ok(())
    }

    fn input_device_added(&mut self, mut device: InputDevice) {
        let leds = self.seat.get_keyboard().map(|k| k.led_state());
        let config = &self.settings.current;
        configure_device(&mut device, &config.touchpad, &config.mouse);
        if let Some(leds) = leds.filter(|_| device.has_capability(DeviceCapability::Keyboard)) {
            device.led_update(leds.into());
        }
        if let Some(native) = self.backend.native() {
            native.devices.push(device);
        }
    }

    /// Applies changed settings for input devices and displays.
    pub fn reconfigure_hardware(&mut self) {
        let config = &self.settings.current;
        let Some(native) = self.backend.native() else {
            return;
        };
        for device in &mut native.devices {
            configure_device(device, &config.touchpad, &config.mouse);
        }
        self.scan_outputs();
    }

    /// Another virtual terminal comes to the front.
    fn session_paused(&mut self) {
        tracing::info!("session paused");
        if self.hdr_is_on() {
            self.end_trial();
        }
        // Releases will go to whoever has the keyboard then.
        self.release_input();
        if let Some(native) = self.backend.native() {
            native.active = false;
            native.libinput.suspend();
            native.manager.pause();
        }
    }

    fn session_resumed(&mut self) {
        tracing::info!("session resumed");
        let Some(native) = self.backend.native() else {
            return;
        };
        if native.libinput.resume().is_err() {
            tracing::error!("cannot take back the input devices");
        }
        if let Err(e) = native.manager.lock().activate(false) {
            tracing::error!("cannot take back the display: {e}");
        }
        native.active = true;
        native.powered = true;
        for monitor in native.monitors.values_mut() {
            // Whatever was under way will never be reported as done.
            monitor.flights.clear();
            monitor.wanted = true;
        }
        self.activity();
        // Displays may have come and gone meanwhile.
        self.scan_outputs();
    }

    /// Switches all displays on or off, keeping everything else as it is.
    pub fn power_outputs(&mut self, on: bool) {
        // Any input asks for them to be on.
        if !on && self.hdr_is_on() {
            self.end_trial();
        }
        let Some(native) = self.backend.native().filter(|n| n.powered != on && n.active) else {
            return;
        };
        native.powered = on;
        self.night.forget_given();
        for monitor in native.monitors.values_mut() {
            monitor.wanted = true;
            // A frame dropped by switching off is never reported as shown.
            monitor.flights.clear();
            if !on && let Err(e) = monitor.drm.with_compositor(|c| c.clear()) {
                tracing::warn!("switching {} off: {e}", monitor.name);
            }
        }
    }

    /// Draws every output that needs it and is ready for it. Runs after each
    /// batch of events, so that one frame shows all of their effects.
    pub fn draw_monitors(&mut self) {
        let (ahead, now) = (self.draws_ahead(), Instant::now());
        let Some(native) = self.backend.native().filter(|n| n.is_showing()) else {
            return;
        };
        let mut due: Vec<_> = native
            .monitors
            .iter()
            .filter(|(_, m)| m.wanted && m.flights.may_draw(ahead, m.refresh(), now))
            .map(|(crtc, m)| (*crtc, m.name.clone(), mode_of(m.mode).refresh))
            .collect();
        if due.is_empty() {
            return;
        }
        // The fastest has the least time, and drawing the others takes some of it.
        due.sort_by_key(|(.., refresh)| std::cmp::Reverse(*refresh));
        self.settle_animations();
        for (crtc, name, _) in due {
            let index = self.screens.iter().position(|s| s.output.name() == name);
            if let Some(index) = index
                && let Err(e) = self.draw_monitor(crtc, index)
            {
                if let Some(profiler) = &mut self.profiler {
                    profiler.record_failed(&name);
                }
                tracing::warn!("drawing on {name}: {e:#}");
                self.retry_later();
            }
        }
        let began = self.stopwatch();
        self.serve_captures();
        self.note_if_long(began, "screen-captured");
        self.popups.cleanup();
        if self.is_animating() {
            // Drawn once the frame just queued is on the screen.
            self.queue_redraw();
        }
    }

    /// Whether frames may be drawn before the last one is on the screen. While HDR
    /// is tried out, what is shown when must be certain.
    fn draws_ahead(&self) -> bool {
        self.settings.current.draw_ahead && !self.hdr_is_on()
    }

    fn retry_later(&mut self) {
        let timer = Timer::from_duration(RETRY);
        let armed = self.loop_handle.insert_source(timer, |_, _, state| {
            state.queue_redraw();
            TimeoutAction::Drop
        });
        if let Err(e) = armed {
            tracing::error!("cannot retry drawing: {e}");
        }
    }

    fn draw_monitor(&mut self, crtc: crtc::Handle, index: usize) -> Result<()> {
        let (began, draws_ahead) = (Instant::now(), self.draws_ahead());
        let animating = self.is_animating();
        if let Some(profiler) = &mut self.profiler {
            profiler.record_attempt(&self.screens[index].output.name());
            profiler.begin(self.backend.renderer(), animating);
        }
        if self.hdr_is_on() && self.lock.is_active() {
            // The lock is not shown through the shader that converts.
            self.end_trial();
        }
        let mut elements = self.output_elements(index, (0, 0).into(), true);
        let shaded = match self.screen_shader {
            Some(_) => self.shade(index, (0, 0).into(), &mut elements),
            None => None,
        };
        if let Some(profiler) = &mut self.profiler {
            profiler.prepared();
        }
        let background = self.clear_color();
        let locked = self.lock.is_active();
        let id = self.screens[index].id;
        let Some(native) = self.backend.native() else {
            return Ok(());
        };
        let background = if native.nudged { nudge(background) } else { background };
        let Some(monitor) = native.monitors.get_mut(&crtc) else {
            return Ok(());
        };
        monitor.wanted = false;

        let renderer = &mut native.renderer;
        let frame = match shaded {
            // The windows are in the scene, so that knows which of them show.
            Some((shown, states)) => {
                Rendered { states, ..monitor.render(renderer, &shown, background)? }
            }
            None => monitor.render(renderer, &elements, background)?,
        };
        let Rendered { unchanged, states, direct_scanout, hardware_cursor, fence, drawn } = frame;
        if unchanged {
            if let Some(profiler) = &mut self.profiler {
                profiler.record_unchanged(&monitor.name);
            }
            // Nothing will be flipped, so nothing paces us: answer frame
            // callbacks one refresh later, or clients would spin.
            if !std::mem::replace(&mut monitor.pacing, true) {
                let refresh = monitor.refresh();
                let timer = Timer::from_duration(refresh);
                let armed = self.loop_handle.insert_source(timer, move |_, _, state| {
                    if let Some(native) = state.backend.native()
                        && let Some(monitor) = native.monitors.get_mut(&crtc)
                    {
                        monitor.pacing = false;
                    }
                    state.send_frames(id);
                    TimeoutAction::Drop
                });
                if armed.is_err() {
                    monitor.pacing = false;
                }
            }
            if locked {
                self.lock_shown(id);
            }
            return Ok(());
        }
        self.hdr_drawn();
        let feedback = self.presentation_feedback(index, &states);
        let Some(native) = self.backend.native() else {
            return Ok(());
        };
        let Some(monitor) = native.monitors.get_mut(&crtc) else {
            return Ok(());
        };
        monitor.drm.queue_frame(Some(feedback)).map_err(|e| anyhow!("page flip: {e}"))?;
        let ahead = monitor.flights.any();
        let refresh = monitor.refresh();
        if draws_ahead && !drawn.is_reached() {
            // Looks again whether to draw ahead: that happens after all events.
            let left = refresh.saturating_sub(began.elapsed());
            let timer = Timer::from_duration(left);
            let armed = self.loop_handle.insert_source(timer, |_, _, _| TimeoutAction::Drop);
            if let Err(e) = armed {
                tracing::warn!("cannot watch how long a frame takes: {e}");
            }
        }
        monitor.flights.add(Flight { began, queued: Instant::now(), drawn, locked });
        if let Some(profiler) = &mut self.profiler {
            let name = monitor.name.clone();
            profiler.record_planes(&name, direct_scanout, hardware_cursor, fence);
            profiler.end(self.backend.renderer(), &name, refresh, ahead);
        }
        self.send_frames(id);
        Ok(())
    }

    /// The hardware now shows the frame queued last.
    fn page_flipped(&mut self, crtc: crtc::Handle, metadata: Option<DrmEventMetadata>) {
        let now = self.clock.now();
        // When the display showed it, if it says so on our clock.
        let time = metadata.as_ref().and_then(|m| match m.time {
            DrmEventTime::Monotonic(t) if !t.is_zero() => Some(t),
            _ => None,
        });
        let sequence = metadata.map(|m| m.sequence);
        let Some(native) = self.backend.native() else {
            return;
        };
        let Some(monitor) = native.monitors.get_mut(&crtc) else {
            return;
        };
        let landed = monitor.flights.landed(Instant::now());
        let locked = landed.as_ref().is_some_and(|f| f.locked);
        let took = landed.map_or(Duration::ZERO, |f| f.queued.elapsed());
        match monitor.drm.frame_submitted() {
            Ok(Some(Some(mut feedback))) => {
                let flags = match time {
                    Some(_) => Kind::Vsync | Kind::HwClock | Kind::HwCompletion,
                    None => Kind::Vsync,
                };
                let refresh = monitor.refresh();
                let sequence = sequence.unwrap_or(0).into();
                let time = time.map_or(now, Into::into);
                feedback.presented(time, Refresh::fixed(refresh), sequence, flags);
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("finishing a frame on {}: {e}", monitor.name);
                // The one drawn ahead was refused. What it changed is missing in
                // all buffers.
                monitor.flights.clear();
                monitor.drm.with_compositor(|c| c.reset_buffer_ages());
                monitor.wanted = true;
            }
        }
        let name = monitor.name.clone();
        self.shader_shown(took);
        if let Some(profiler) = &mut self.profiler {
            let told = time.map(|t| Duration::from(now).saturating_sub(t));
            profiler.shown(&name, told, sequence);
        }
        if locked
            && let Some(id) = self.screens.iter().find(|s| s.output.name() == name).map(|s| s.id)
        {
            self.lock_shown(id);
        }
    }

    /// Whether variable refresh is on for an output, for diagnostics.
    pub fn output_vrr(&mut self, name: &str) -> bool {
        let native = self.backend.native();
        native
            .and_then(|n| n.monitor_named(name))
            .is_some_and(|m| m.drm.with_compositor(|c| c.vrr_enabled()))
    }
}

impl Identity {
    pub fn properties(self) -> PhysicalProperties {
        PhysicalProperties {
            size: (self.size_mm.0 as i32, self.size_mm.1 as i32).into(),
            subpixel: self.subpixel,
            make: self.make,
            model: self.model,
            serial_number: self.serial,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nudge_is_noticed_but_not_seen() {
        for most in [255.0_f32, 1023.0] {
            for value in 0..=most as u32 {
                let color = Color32F::new(0.25, 0.5, value as f32 / most, 1.0);
                let nudged = nudge(color);
                assert_ne!(nudged, color);
                assert_eq!((nudged.b() * most).round() as u32, value);
                assert!((0.0..=1.0).contains(&nudged.b()));
            }
        }
    }
}
