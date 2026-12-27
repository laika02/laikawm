//! What the machine is up to while frames are drawn: how fast the GPU runs, and
//! what may hold it back. For the profiler.
//!
//! Reading any of it takes a tenth of a millisecond or more, so a thread does.
//! It sleeps while nothing is drawn.

use std::{
    fs,
    io::{Read as _, Seek as _},
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use smithay::backend::{egl::EGLDevice, renderer::gles::GlesRenderer};

/// How often to look for what changes seldom.
const SELDOM: Duration = Duration::from_secs(2);

pub enum Told {
    /// The GPU's clock in MHz, just after this frame was handed to it.
    Clock(u64, f64),
    /// Power and limits, at the start and when they change.
    Power(Value),
}

pub struct Watch {
    frames: Sender<u64>,
    told: Receiver<Told>,
    /// In MHz.
    pub fastest: Option<f64>,
}

fn text(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn number(path: impl AsRef<Path>) -> Option<f64> {
    text(path)?.parse().ok()
}

/// Where the kernel tells about the GPU that this renderer uses.
fn directory(renderer: &GlesRenderer) -> Option<PathBuf> {
    let device = EGLDevice::device_for_display(renderer.egl_context().display()).ok()?;
    let node = device.try_get_render_node().ok()??;
    let all = format!("/sys/dev/char/{}:{}/device/drm", node.major(), node.minor());
    let mut cards = fs::read_dir(all).ok()?.flatten().map(|e| e.path());
    cards.find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card")))
}

/// None without a battery of its own.
fn on_battery(supplies: &Path) -> Option<bool> {
    let mut known = None;
    for supply in fs::read_dir(supplies).ok()?.flatten().map(|e| e.path()) {
        // Mice and the like have batteries, too.
        let own = text(supply.join("scope")).is_none_or(|s| s != "Device");
        if own && text(supply.join("type")).as_deref() == Some("Battery") {
            let empties = text(supply.join("status")).as_deref() == Some("Discharging");
            known = Some(known.unwrap_or(false) || empties);
        }
    }
    known
}

/// What the kernel gives as reasons for a lower clock.
fn throttled(gpu: &Path) -> Vec<String> {
    let mut reasons: Vec<_> = fs::read_dir(gpu.join("gt/gt0"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let reason = name.strip_prefix("throttle_reason_")?.to_string();
            (reason != "status" && text(e.path()).as_deref() == Some("1")).then_some(reason)
        })
        .collect();
    reasons.sort();
    reasons
}

fn power(gpu: Option<&Path>) -> Value {
    json!({
        "event": "power",
        "battery": on_battery(Path::new("/sys/class/power_supply")),
        "profile": text("/sys/firmware/acpi/platform_profile"),
        "gpu_fastest_mhz": gpu.and_then(|g| number(g.join("gt_RP0_freq_mhz"))),
        "gpu_limit_mhz": gpu.and_then(|g| number(g.join("gt_max_freq_mhz"))),
        "gpu_throttled": gpu.map(throttled),
    })
}

impl Watch {
    pub fn new(renderer: &GlesRenderer) -> Option<Self> {
        let gpu = directory(renderer);
        let fastest = gpu.as_ref().and_then(|g| number(g.join("gt_RP0_freq_mhz")));
        let (frames, asked) = channel();
        let (tell, told) = channel();
        let work = move || watch(gpu.as_deref(), &asked, &tell);
        std::thread::Builder::new().name("profiler".into()).spawn(work).ok()?;
        Some(Self { frames, told, fastest })
    }

    /// A frame was just handed to the GPU.
    pub fn frame(&self, entry: u64) {
        // It only ends together with us.
        let _ = self.frames.send(entry);
    }

    pub fn told(&self) -> impl Iterator<Item = Told> {
        self.told.try_iter()
    }
}

fn watch(gpu: Option<&Path>, asked: &Receiver<u64>, tell: &Sender<Told>) {
    // Only Intel's driver has this.
    let mut clock = gpu.and_then(|g| fs::File::open(g.join("gt_act_freq_mhz")).ok());
    let (mut last, mut again) = (Value::Null, Instant::now());
    while let Ok(entry) = asked.recv() {
        // Too late for all but the newest.
        let entry = asked.try_iter().last().unwrap_or(entry);
        let mut mhz = String::new();
        let read = clock.as_mut().and_then(|file| {
            file.rewind().ok()?;
            file.read_to_string(&mut mhz).ok()?;
            mhz.trim().parse().ok()
        });
        // It is 0 while the GPU sleeps.
        if let Some(mhz) = read.filter(|v| *v > 0.0)
            && tell.send(Told::Clock(entry, mhz)).is_err()
        {
            return;
        }
        if Instant::now() >= again {
            let new = power(gpu);
            if new != last {
                last = new.clone();
                let _ = tell.send(Told::Power(new));
            }
            again = Instant::now() + SELDOM;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batteries_and_limits() {
        let root = std::env::temp_dir().join(format!("laikawm-hardware-{}", std::process::id()));
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let supplies = root.join("power");
        assert_eq!(on_battery(&supplies), None);
        write("power/AC/type", "Mains\n");
        write("power/mouse/type", "Battery\n");
        write("power/mouse/scope", "Device\n");
        write("power/mouse/status", "Discharging\n");
        assert_eq!(on_battery(&supplies), None);
        write("power/BAT0/type", "Battery\n");
        write("power/BAT0/status", "Full\n");
        assert_eq!(on_battery(&supplies), Some(false));
        write("power/BAT1/type", "Battery\n");
        write("power/BAT1/status", "Discharging\n");
        assert_eq!(on_battery(&supplies), Some(true));

        assert!(throttled(&root).is_empty());
        for (name, value) in [("status", "1"), ("thermal", "1"), ("pl1", "1"), ("pl2", "0")] {
            write(&format!("gt/gt0/throttle_reason_{name}"), value);
        }
        assert_eq!(throttled(&root), ["pl1", "thermal"]);
        fs::remove_dir_all(root).unwrap();
    }
}
