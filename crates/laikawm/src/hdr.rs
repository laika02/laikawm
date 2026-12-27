//! A trial of HDR: for some seconds, one display gets PQ and BT.2020.
//!
//! The conversion is a screen shader, and the display follows it: whatever ends
//! the shader ends this too. Smithay leaves the properties set here alone. They
//! outlive us, though, so a display is also checked when we take it.
//!
//! The first converted frame goes out before the display changes, and it changes
//! back before the last one. The other way round, white would flash at full power.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use smithay::{
    backend::drm::DrmDeviceFd,
    reexports::drm::control::{
        AtomicCommitFlags, Device as _, ResourceHandle, atomic::AtomicModeReq, connector, crtc,
        property,
    },
};
use wm_config::ScreenShader;

use crate::state::State;

pub const SHADER: &str = include_str!("../../../config/shaders/hdr.frag");
/// In CTA-861 and the kernel.
const PQ: u8 = 2;

#[derive(Default)]
pub struct Hdr {
    trial: Option<Trial>,
    /// What came of the last one.
    report: Value,
}

struct Trial {
    fd: DrmDeviceFd,
    connector: connector::Handle,
    /// What to set once a converted frame is on the screen, then what was set.
    blob: u64,
    on: AtomicModeReq,
    off: AtomicModeReq,
    /// A converted frame is on its way. One from before may be, until then.
    drawn: bool,
    begun: Option<Instant>,
}

impl Drop for Trial {
    fn drop(&mut self) {
        if self.begun.is_some()
            && let Err(e) =
                self.fd.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, self.off.clone())
        {
            tracing::error!("cannot end HDR: {e}");
        }
        let _ = self.fd.destroy_property_blob(self.blob);
    }
}

type Properties = HashMap<String, (property::Handle, property::Info, u64)>;

fn properties(fd: &DrmDeviceFd, of: impl ResourceHandle) -> std::io::Result<Properties> {
    let set = fd.get_properties(of)?;
    let (handles, values) = set.as_props_and_values();
    let about = |(handle, value): (&property::Handle, &u64)| {
        let info = fd.get_property(*handle)?;
        Ok((info.name().to_string_lossy().into_owned(), (*handle, info, *value)))
    };
    handles.iter().zip(values).map(about).collect()
}

fn named(info: &property::Info, name: &str) -> Option<u64> {
    let property::ValueType::Enum(values) = info.value_type() else {
        return None;
    };
    let (_, all) = values.values();
    all.iter().find(|v| v.name().to_bytes() == name.as_bytes()).map(|v| v.value())
}

/// What a display says about itself.
#[derive(Debug, PartialEq)]
struct Abilities {
    /// x and y of red, green, blue and white, in 1/1024.
    points: [u16; 8],
    /// In cd/m², or 0 if it does not say.
    most: f64,
    least: f64,
}

impl Abilities {
    /// None if it cannot do PQ with BT.2020.
    fn read(edid: &[u8]) -> Option<Self> {
        let base = edid.get(..128)?;
        let low = |i: usize, shift: u32| u16::from(base[25 + i / 4] >> shift & 3);
        // Two bits each, from the top of the first byte down.
        let point = |i: usize| u16::from(base[27 + i]) << 2 | low(i, 6 - 2 * (i as u32 % 4));
        let points = std::array::from_fn(point);
        let (mut wide, mut light) = (false, None);
        for block in edid[128..].as_chunks::<128>().0.iter().filter(|b| b[0] == 2) {
            // Detailed timings begin there, after the data blocks.
            let mut rest = block.get(4..usize::from(block[2]).min(127)).unwrap_or(&[]);
            while let [head, tail @ ..] = rest {
                let length = usize::from(head & 31).min(tail.len());
                let (data, next) = tail.split_at(length);
                rest = next;
                match (head >> 5, data) {
                    (7, [5, spaces, ..]) => wide |= spaces & 0x80 != 0,
                    (7, [6, curves, _, levels @ ..]) if curves & 4 != 0 => {
                        let level = |i: usize| levels.get(i).copied().filter(|v| *v != 0);
                        let most = level(0).map_or(0.0, |v| 50.0 * (f64::from(v) / 32.0).exp2());
                        let share = level(2).map_or(0.0, |v| f64::from(v) / 255.0);
                        light = Some((most, most * share * share / 100.0));
                    }
                    _ => {}
                }
            }
        }
        light.filter(|_| wide).map(|(most, least)| Self { points, most, least })
    }
}

/// `struct hdr_output_metadata`: what the light of the content may be.
fn metadata(display: &Abilities) -> [u8; 32] {
    let mut data = [0; 32];
    data[4] = PQ;
    let points = display.points.map(|v| (f64::from(v) / 1024.0 * 50000.0).round() as u16);
    let most = display.most.round() as u16;
    let light = [most, (display.least * 10000.0).round() as u16, most, 0];
    for (i, value) in points.into_iter().chain(light).enumerate() {
        data[6 + 2 * i..8 + 2 * i].copy_from_slice(&value.to_ne_bytes());
    }
    data
}

/// Undoes what a session that did not end well has left behind.
pub fn clean(fd: &DrmDeviceFd, connector: connector::Handle) {
    let Ok(properties) = properties(fd, connector) else {
        return;
    };
    let mut request = AtomicModeReq::new();
    let mut any = false;
    for name in ["HDR_OUTPUT_METADATA", "Colorspace"] {
        if let Some((handle, _, value)) = properties.get(name)
            && *value != 0
        {
            request.add_raw_property(connector.into(), *handle, 0);
            any = true;
        }
    }
    if any {
        let result = fd.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request);
        tracing::info!("a display was left in HDR; ending that: {result:?}");
    }
}

impl Trial {
    fn new(fd: DrmDeviceFd, connector: connector::Handle, crtc: crtc::Handle) -> Result<Self> {
        let ours = properties(&fd, connector)?;
        let edid = ours.get("EDID").filter(|p| p.2 != 0).context("the display has no EDID")?;
        let abilities = Abilities::read(&fd.get_property_blob(edid.2)?)
            .context("this display does not say that it can do HDR10")?;
        let own = metadata(&abilities);
        let (space, about, _) = ours.get("Colorspace").context("the driver has no Colorspace")?;
        let wide = named(about, "BT2020_RGB").context("the driver has no BT2020_RGB")?;
        let (hdr, ..) = ours.get("HDR_OUTPUT_METADATA").context("the driver has no HDR")?;
        let blob: u64 = fd.create_property_blob(&own)?.into();
        let (mut on, mut off) = (AtomicModeReq::new(), AtomicModeReq::new());
        for (property, value) in [(*space, wide), (*hdr, blob)] {
            on.add_raw_property(connector.into(), property, value);
            off.add_raw_property(connector.into(), property, 0);
        }
        // Gamma tables are for SDR, and small ones leave only 8 bits a color.
        if let Some((gamma, ..)) = properties(&fd, crtc)?.get("GAMMA_LUT") {
            on.add_raw_property(crtc.into(), *gamma, 0);
        }
        let trial = Self { fd, connector, blob, on, off, drawn: false, begun: None };
        let test = AtomicCommitFlags::ALLOW_MODESET | AtomicCommitFlags::TEST_ONLY;
        trial.fd.atomic_commit(test, trial.on.clone()).context("the driver refuses")?;
        Ok(trial)
    }

    /// Changes the display, and tells what the driver made of it.
    fn begin(&mut self) -> Result<Value> {
        let began = Instant::now();
        self.begun = Some(began);
        self.fd.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, self.on.clone())?;
        let took = began.elapsed().as_secs_f64() * 1000.0;
        let now = properties(&self.fd, self.connector)?;
        let value = |name: &str| now.get(name).map(|p| p.2);
        Ok(json!({
            "switched_in_ms": took,
            "colorspace": value("Colorspace"),
            "metadata": value("HDR_OUTPUT_METADATA") == Some(self.blob),
            "max_bpc": value("max bpc"),
            "link_status": value("link-status"),
        }))
    }
}

impl State {
    pub fn hdr_report(&self) -> Value {
        json!({ "on": self.hdr.trial.as_ref().is_some_and(|t| t.begun.is_some()), "last": self.hdr.report })
    }

    pub fn hdr_is_on(&self) -> bool {
        self.hdr.trial.is_some()
    }

    /// `white` is how bright the desktop's white is to be, in cd/m².
    pub fn try_hdr(&mut self, time: Duration, white: f64, picture: bool) -> Result<()> {
        self.end_trial();
        if self.lock.is_active() {
            bail!("not while the session is locked");
        }
        let native = self.backend.native().context("only on a real display")?;
        let (fd, connector, crtc) = native.only_display()?;
        let trial = Trial::new(fd, connector, crtc)?;
        let wanted = ScreenShader {
            enabled: true,
            file: None,
            fps: 0.0,
            // On a plane of its own, the pointer would not be converted.
            pointer_plane: false,
            values: vec![
                ("white".into(), white),
                ("picture".into(), if picture { 1.0 } else { 0.0 }),
            ],
        };
        self.show_through(SHADER, &wanted, time)?;
        let format = match self.backend.native().map(|n| n.deep_color(crtc, true)) {
            Some(Ok(format)) => format,
            other => {
                self.end_trial();
                return Err(other.and_then(Result::err).unwrap_or_else(|| anyhow!("no display")));
            }
        };
        self.hdr.report = json!({ "format": format });
        self.hdr.trial = Some(trial);
        Ok(())
    }

    /// A converted frame was drawn.
    pub fn hdr_drawn(&mut self) {
        if let Some(trial) = &mut self.hdr.trial {
            trial.drawn = true;
        }
    }

    /// The last frame drawn is on the screen.
    pub fn hdr_shown(&mut self) {
        let Some(trial) = self.hdr.trial.as_mut().filter(|t| t.drawn && t.begun.is_none()) else {
            return;
        };
        match trial.begin() {
            Ok(report) => {
                tracing::info!("HDR is on: {report}");
                self.hdr.report["set"] = report;
            }
            Err(e) => {
                tracing::error!("HDR: {e:#}");
                self.hdr.report["error"] = format!("{e:#}").into();
                self.end_trial();
            }
        }
    }

    /// The shader is gone, so the display must go back too.
    pub fn end_hdr(&mut self) {
        let Some(trial) = self.hdr.trial.take() else {
            return;
        };
        let lasted = trial.begun.map(|t| t.elapsed().as_secs_f64());
        self.hdr.report["lasted_seconds"] = json!(lasted);
        drop(trial);
        tracing::info!("HDR is over after {lasted:?} s");
        if let Some(native) = self.backend.native()
            && let Err(e) =
                native.only_display().and_then(|(_, _, crtc)| native.deep_color(crtc, false))
        {
            tracing::warn!("back to 8 bits a color: {e:#}");
        }
        self.night.forget_given();
        self.queue_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of a laptop's EDID that matter: B140ZAN02.1.
    fn edid(colorimetry: u8, curves: u8) -> Vec<u8> {
        let mut edid = vec![0; 256];
        // R(.682,.316) G(.261,.692) B(.142,.057) W(.324,.341)
        let points: [u16; 8] = [698, 324, 267, 709, 145, 58, 332, 349];
        for (i, v) in points.into_iter().enumerate() {
            edid[27 + i] = (v >> 2) as u8;
            edid[25 + i / 4] |= ((v & 3) as u8) << (6 - 2 * (i % 4));
        }
        edid[128..132].copy_from_slice(&[2, 3, 15, 0]);
        edid[132..136].copy_from_slice(&[0xe3, 5, colorimetry, 0]);
        edid[136..143].copy_from_slice(&[0xe6, 6, curves, 1, 0x6b, 0x6b, 0x23]);
        edid
    }

    #[test]
    fn displays_tell_what_they_can_do() {
        let able = Abilities::read(&edid(0x80, 5)).unwrap();
        assert_eq!(able.points, [698, 324, 267, 709, 145, 58, 332, 349]);
        assert!((able.most - 507.62).abs() < 0.01 && (able.least - 0.0956).abs() < 0.001);
        assert_eq!(Abilities::read(&edid(0, 5)), None);
        assert_eq!(Abilities::read(&edid(0x80, 1)), None);
        // Whatever a display sends, reading it must not fail.
        let whole = edid(0x80, 5);
        for length in 0..whole.len() {
            assert_eq!(Abilities::read(&whole[..length]), None);
        }
        for (at, value) in (128..256).flat_map(|at| (0..=255).map(move |v| (at, v))) {
            let mut odd = whole.clone();
            odd[at] = value;
            Abilities::read(&odd);
        }
    }

    #[test]
    fn metadata_is_laid_out_as_the_kernel_has_it() {
        let data = metadata(&Abilities::read(&edid(0x80, 5)).unwrap());
        let at = |i: usize| u16::from_ne_bytes([data[i], data[i + 1]]);
        assert_eq!(data[..6], [0, 0, 0, 0, PQ, 0]);
        assert_eq!([at(6), at(8), at(18), at(20)], [34082, 15820, 16211, 17041]);
        assert_eq!([at(22), at(24), at(26), at(28)], [508, 956, 508, 0]);
        assert_eq!(data[30..], [0, 0]);
    }
}
