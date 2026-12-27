//! Night light: warmer colors by way of the display's gamma tables, and
//! wlr-gamma-control, for programs such as gammastep that do the same.

use std::{collections::HashMap, fs::File, io::Read, time::Duration};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use smithay::{
    output::Output,
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_protocols_wlr::gamma_control::v1::server::{
            zwlr_gamma_control_manager_v1::{
                self as manager, ZwlrGammaControlManagerV1 as Manager,
            },
            zwlr_gamma_control_v1::{self as control, ZwlrGammaControlV1 as Control},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};
use wm_config::NightMode;

use crate::state::{ClientState, State};

/// How often to compare the time with the schedule.
const TICK: Duration = Duration::from_secs(20);
/// Pause before trying again after the hardware refused.
const RETRY: Duration = Duration::from_millis(200);
/// Table size pretended to in nested sessions, which have no tables.
const NESTED_SIZE: u32 = 256;

/// A program that sets the gamma of one output.
struct Holder {
    control: Control,
    output: String,
    table: Option<Vec<u16>>,
}

#[derive(Default)]
pub struct Night {
    /// Set by hand, and what the schedule said then: the next time it
    /// changes its mind, it takes over again.
    forced: Option<(bool, bool)>,
    /// Instead of the configured temperature.
    temperature: Option<i32>,
    clients: Vec<Holder>,
    /// The tables of the displays may be out of date.
    pub dirty: bool,
    /// The table each display was given last. Giving it one waits for a refresh.
    given: HashMap<String, Vec<u16>>,
    ticking: bool,
}

/// Minutes since local midnight.
fn minute_of_day() -> u32 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let seconds = now.unwrap_or_default().as_secs() as libc::time_t;
    // SAFETY: an all-zero `tm` is valid, and both pointers are to locals.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut tm);
        tm
    };
    (tm.tm_hour * 60 + tm.tm_min).clamp(0, 24 * 60 - 1) as u32
}

/// How much red, green and blue a white of this temperature has, from 0 to
/// 1. Tanner Helland's approximation, relative to 6500 K.
fn white(kelvin: i32) -> [f64; 3] {
    let raw = |kelvin: f64| {
        let t = kelvin / 100.0;
        let red = if t <= 66.0 { 255.0 } else { 329.7 * (t - 60.0).powf(-0.1332) };
        let green =
            if t <= 66.0 { 99.47 * t.ln() - 161.12 } else { 288.12 * (t - 60.0).powf(-0.0755) };
        let blue = match t {
            t if t >= 66.0 => 255.0,
            t if t <= 19.0 => 0.0,
            t => 138.52 * (t - 10.0).ln() - 305.04,
        };
        [red, green, blue].map(|v: f64| v.clamp(0.0, 255.0))
    };
    let (this, neutral) = (raw(kelvin as f64), raw(6500.0));
    std::array::from_fn(|i| (this[i] / neutral[i]).min(1.0))
}

/// Red, green and blue tables of `size` entries each, one after the other.
fn table(kelvin: i32, size: u32) -> Vec<u16> {
    let last = size.saturating_sub(1).max(1) as f64;
    let ramp =
        |level: f64| (0..size).map(move |i| (i as f64 / last * level * 65535.0).round() as u16);
    white(kelvin).into_iter().flat_map(ramp).collect()
}

impl Night {
    /// Displays may not have the tables any more that they were given.
    pub fn forget_given(&mut self) {
        self.given.clear();
        self.dirty = true;
    }
}

impl State {
    fn night_is_due(&self) -> bool {
        self.settings.current.night_light.is_due(minute_of_day())
    }

    pub fn night_is_on(&self) -> bool {
        self.night.forced.map_or_else(|| self.night_is_due(), |(on, _)| on)
    }

    pub fn night_temperature(&self) -> i32 {
        self.night.temperature.unwrap_or(self.settings.current.night_light.temperature)
    }

    pub fn night_mode(&self) -> &'static str {
        match self.night.forced {
            Some((true, _)) => "on",
            Some((false, _)) => "off",
            None => "auto",
        }
    }

    pub fn set_night_light(&mut self, mode: NightMode, temperature: Option<i32>) {
        let due = self.night_is_due();
        self.night.forced = match mode {
            NightMode::On => Some((true, due)),
            NightMode::Off => Some((false, due)),
            NightMode::Auto => None,
            NightMode::Toggle => Some((!self.night_is_on(), due)),
        };
        self.night.temperature = temperature;
        self.night.dirty = true;
        self.events_dirty = true;
    }

    /// Follows the schedule from now on, if there is one.
    pub fn watch_night_schedule(&mut self) {
        self.night.dirty = true;
        if self.night.ticking || self.settings.current.night_light.schedule.is_none() {
            return;
        }
        let mut was_due = self.night_is_due();
        let tick = move |state: &mut State| {
            if state.settings.current.night_light.schedule.is_none() {
                state.night.ticking = false;
                return TimeoutAction::Drop;
            }
            let due = state.night_is_due();
            state.night.forced.take_if(|(_, then)| *then != due);
            if std::mem::replace(&mut was_due, due) != due {
                state.night.dirty = true;
                state.events_dirty = true;
            }
            TimeoutAction::ToDuration(TICK)
        };
        let mut tick = tick;
        let timer = Timer::from_duration(TICK);
        let armed = self.loop_handle.insert_source(timer, move |_, _, state| tick(state));
        self.night.ticking = armed.is_ok();
    }

    fn gamma_size(&mut self, output: &str) -> Option<u32> {
        match self.backend.native() {
            Some(native) => native.gamma_size(output).filter(|size| *size > 1),
            None => Some(NESTED_SIZE),
        }
    }

    /// Whether a program controls an output's gamma, for diagnostics.
    pub fn gamma_is_controlled(&self, output: &str) -> bool {
        self.night.clients.iter().any(|c| c.output == output && c.table.is_some())
    }

    /// Takes the tint off the displays: what is shown next, such as another
    /// session, may not think of doing it. If we stay after all, it returns.
    pub fn neutral_gamma(&mut self) {
        if self.hdr_is_on() {
            self.end_trial();
        }
        if !self.backend.is_showing() {
            return;
        }
        self.night.dirty = false;
        self.night.given.clear();
        let names: Vec<_> = self.screens.iter().map(|s| s.output.name()).collect();
        for name in names {
            if let Some(size) = self.gamma_size(&name)
                && let Some(native) = self.backend.native()
                && let Err(e) = native.set_gamma(&name, &table(6500, size))
            {
                tracing::debug!("resetting the gamma of {name}: {e}");
            }
        }
        let timer = Timer::from_duration(Duration::from_secs(1));
        let _ = self.loop_handle.insert_source(timer, |_, _, state| {
            state.night.dirty = true;
            TimeoutAction::Drop
        });
    }

    /// Hands the displays their tables, if anything about them changed.
    pub fn update_gamma(&mut self) {
        // Its tables are not for HDR, and come back after it.
        if self.hdr_is_on() || !self.backend.is_showing() || !std::mem::take(&mut self.night.dirty)
        {
            return;
        }
        let kelvin = if self.night_is_on() { self.night_temperature() } else { 6500 };
        let names: Vec<_> = self.screens.iter().map(|s| s.output.name()).collect();
        let mut failed = false;
        for name in names {
            let Some(size) = self.gamma_size(&name) else { continue };
            // Programs that ask for it have precedence.
            let own = self.night.clients.iter().find(|c| c.output == name);
            let table = own.and_then(|c| c.table.clone()).unwrap_or_else(|| table(kelvin, size));
            let Some(native) = self.backend.native() else { continue };
            if self.night.given.get(&name) == Some(&table) {
                continue;
            }
            match native.set_gamma(&name, &table) {
                Ok(()) => drop(self.night.given.insert(name, table)),
                Err(e) => {
                    tracing::debug!("setting the gamma of {name}: {e}");
                    self.night.given.remove(&name);
                    failed = true;
                }
            }
        }
        if failed {
            let timer = Timer::from_duration(RETRY);
            let _ = self.loop_handle.insert_source(timer, |_, _, state| {
                state.night.dirty = true;
                TimeoutAction::Drop
            });
        }
    }

    /// Reads the table a program sends. Never waits: files are complete, and
    /// a pipe must have been filled already.
    fn read_table(&mut self, output: &str, fd: std::os::fd::OwnedFd) -> Option<Vec<u16>> {
        let size = self.gamma_size(output)? as usize;
        let flags = fcntl_getfl(&fd).ok()?;
        fcntl_setfl(&fd, flags | OFlags::NONBLOCK).ok()?;
        let mut bytes = vec![0; size * 3 * 2];
        File::from(fd).read_exact(&mut bytes).ok()?;
        Some(bytes.as_chunks().0.iter().map(|pair| u16::from_ne_bytes(*pair)).collect())
    }
}

/// Marks the global and its managers.
pub struct Marker;

pub fn announce(display: &DisplayHandle) {
    display.create_global::<State, Manager, _>(1, Marker);
}

impl GlobalDispatch2<Manager, State> for Marker {
    fn bind(
        &self,
        _: &mut State,
        _: &DisplayHandle,
        _: &Client,
        resource: New<Manager>,
        init: &mut DataInit<'_, State>,
    ) {
        init.init(resource, Marker);
    }

    fn can_view(&self, client: &Client) -> bool {
        ClientState::is_trusted(client)
    }
}

impl Dispatch2<Manager, State> for Marker {
    fn request(
        &self,
        state: &mut State,
        _: &Client,
        _: &Manager,
        request: manager::Request,
        _: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        let manager::Request::GetGammaControl { id, output } = request else { return };
        let control = init.init(id, Marker);
        let name = Output::from_resource(&output).map(|o| o.name());
        let taken = |name: &String| state.night.clients.iter().any(|c| c.output == *name);
        let Some(name) = name.filter(|name| !taken(name)) else {
            control.failed();
            return;
        };
        match state.gamma_size(&name) {
            Some(size) => {
                control.gamma_size(size);
                state.night.clients.push(Holder { control, output: name, table: None });
            }
            None => control.failed(),
        }
    }
}

impl Dispatch2<Control, State> for Marker {
    fn request(
        &self,
        state: &mut State,
        _: &Client,
        resource: &Control,
        request: control::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, State>,
    ) {
        let control::Request::SetGamma { fd } = request else { return };
        let Some(i) = state.night.clients.iter().position(|c| c.control == *resource) else {
            return;
        };
        let output = state.night.clients[i].output.clone();
        match state.read_table(&output, fd) {
            Some(table) => state.night.clients[i].table = Some(table),
            None => {
                state.night.clients.remove(i);
                resource.failed();
            }
        }
        state.night.dirty = true;
        state.events_dirty = true;
    }

    fn destroyed(&self, state: &mut State, _: ClientId, resource: &Control) {
        state.night.clients.retain(|c| c.control != *resource);
        state.night.dirty = true;
        state.events_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_get_warmer() {
        let neutral = table(6500, 256);
        assert_eq!(neutral.len(), 768);
        for channel in neutral.chunks(256) {
            assert_eq!((channel[0], channel[255]), (0, 65535));
            assert!(channel.is_sorted());
        }
        let last = |kelvin| {
            let t = table(kelvin, 256);
            [t[255], t[511], t[767]]
        };
        let ([r, g, b], [_, g2, b2]) = (last(4000), last(2500));
        assert!(r == 65535 && r > g && g > b, "{r} {g} {b}");
        assert!(g > g2 && b > b2);
    }
}
