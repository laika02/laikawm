//! Where the time of a frame goes, shown on screen and over IPC. Exists only
//! while the configuration says `profiler on`.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::CStr,
    rc::Rc,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            },
            gles::{
                GlesRenderer,
                ffi::{self, Gles2, types::GLuint},
            },
        },
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Physical, Rectangle, Size, Transform},
};

use wm_config::{Color, Config, Switch};

use crate::{
    canvas::{Canvas, mix, width},
    hardware::{Told, Watch},
    history::{self, Frame, History, ms},
    state::{State, identity},
};

/// How many frames the numbers are about.
const KEPT: usize = 240;
/// How often the panel changes, at most.
const REFRESH: Duration = Duration::from_millis(500);
/// Frames shown later than this many refreshes after they were begun have
/// missed one. A frame begun just before a refresh rightly takes the next.
const LATE: f64 = 1.5;

/// How often to compare the GPU's clock with ours.
const CLOCKS: Duration = Duration::from_secs(1);
/// So long after a frame, it is still known when the display refreshes.
const STEADY: Duration = Duration::from_secs(5);
/// How often late frames go to the log, at most.
const LOG: Duration = Duration::from_secs(60);

/// Pairs of GPU timestamps, before and after something.
type Span = (GLuint, GLuint);

struct Waiting {
    output: String,
    frame: u64,
    start: Instant,
    whole: Span,
    blur: Vec<Span>,
}

#[derive(Default)]
struct Gpu {
    supported: bool,
    unused: Vec<GLuint>,
    /// The frame being drawn: its start, and the blurs in it so far.
    open: Option<(GLuint, Vec<Span>)>,
    waiting: VecDeque<Waiting>,
    /// What the GPU's clock said, in nanoseconds, and when that was.
    clock: Option<(Instant, i64)>,
}

impl Gpu {
    fn stamp(&mut self, gl: &Gles2) -> GLuint {
        let query = self.unused.pop().unwrap_or_else(|| {
            let mut query = 0;
            // SAFETY: room for the one query asked for.
            unsafe { gl.GenQueriesEXT(1, &mut query) };
            query
        });
        // SAFETY: the extension is there, or nobody would call this.
        unsafe { gl.QueryCounterEXT(query, ffi::TIMESTAMP_EXT) };
        query
    }

    /// Compares the GPU's clock with ours. They drift apart slowly.
    fn compare_clocks(&mut self, gl: &Gles2) {
        if self.clock.is_some_and(|(at, _)| at.elapsed() < CLOCKS) || !gl.GetInteger64v.is_loaded()
        {
            return;
        }
        let (at, mut time) = (Instant::now(), 0);
        // SAFETY: room for the one integer asked for.
        unsafe { gl.GetInteger64v(ffi::TIMESTAMP_EXT, &mut time) };
        self.clock = (time > 0).then_some((at, time));
    }

    fn give_up_open(&mut self) {
        if let Some((start, blur)) = self.open.take() {
            self.unused.push(start);
            self.unused.extend(blur.into_iter().flat_map(|(a, b)| [a, b]));
        }
    }

    /// Results that have arrived, with output and frame. Never waits.
    fn collect(&mut self, gl: &Gles2) -> Vec<(String, u64, history::Gpu)> {
        let mut out = Vec::new();
        while let Some(next) = self.waiting.front() {
            let mut ready = 0;
            // SAFETY: the query exists, and the result is one integer.
            unsafe {
                gl.GetQueryObjectuivEXT(next.whole.1, ffi::QUERY_RESULT_AVAILABLE, &mut ready);
            }
            if ready == 0 {
                break;
            }
            let Some(done) = self.waiting.pop_front() else {
                break;
            };
            let read = |query| {
                let mut time = 0;
                // SAFETY: as above. Earlier queries are ready before later ones.
                unsafe { gl.GetQueryObjecti64vEXT(query, ffi::QUERY_RESULT, &mut time) };
                time
            };
            let length = |(a, b): Span| (read(b) - read(a)).max(0) as f64 / 1e6;
            let blur = done.blur.iter().map(|span| length(*span)).sum();
            // Milliseconds from the start of the frame until the GPU's clock said so.
            let since = |(at, base): (Instant, i64), time: i64| {
                let start = done.start.checked_duration_since(at).map(ms);
                let start = start.unwrap_or_else(|| -ms(at - done.start));
                (time - base) as f64 / 1e6 - start
            };
            let span =
                self.clock.map(|c| (since(c, read(done.whole.0)), since(c, read(done.whole.1))));
            // Its clock starts again now and then.
            let span = span.filter(|(a, b)| *a > -1.0 && a <= b && *b < 10_000.0);
            let times = history::Gpu { whole: length(done.whole), blur, span };
            out.push((done.output, done.frame, times));
            self.unused.extend([done.whole.0, done.whole.1]);
            self.unused.extend(done.blur.into_iter().flat_map(|(a, b)| [a, b]));
        }
        out
    }
}

/// Lets blur, which happens in the middle of drawing, be timed by itself.
#[derive(Clone, Default)]
pub struct Probe(Rc<RefCell<Gpu>>);

impl Probe {
    /// Marks the start; pass the result to `blurred`.
    pub fn blurring(&self, gl: &Gles2) -> Option<GLuint> {
        let mut gpu = self.0.borrow_mut();
        gpu.open.is_some().then(|| gpu.stamp(gl))
    }

    pub fn blurred(&self, gl: &Gles2, start: Option<GLuint>) {
        let mut gpu = self.0.borrow_mut();
        let Some(start) = start else { return };
        let end = gpu.stamp(gl);
        if let Some((_, blur)) = &mut gpu.open {
            blur.push((start, end));
        }
    }
}

struct Sample {
    frame: u64,
    /// Its id in the history.
    entry: u64,
    at: Instant,
    /// Milliseconds. `cpu` includes `prepare`.
    cpu: f64,
    prepare: f64,
    gpu: Option<f64>,
    blur: f64,
    late: bool,
}

/// Per-output lifetime counters, independent of the rolling 240-frame window.
#[derive(Default, Clone, Copy)]
pub struct OutputCounters {
    pub redraw_requests: u64,
    pub attempts: u64,
    pub unchanged: u64,
    pub presented: u64,
    pub failed: u64,
    pub late_total: u64,
    pub direct_scanout: u64,
    pub composed: u64,
    pub hardware_cursor: u64,
}

/// Capture pipeline counters across all sessions.
#[derive(Default, Clone, Copy)]
pub struct CaptureCounters {
    pub requests: u64,
    pub served_shm: u64,
    pub served_dmabuf: u64,
    pub unchanged: u64,
    pub failed: u64,
}

#[derive(Default)]
struct Track {
    samples: VecDeque<Sample>,
    count: u64,
    /// Milliseconds between refreshes.
    refresh: f64,
    /// Started, but not on the screen yet.
    flying: VecDeque<Flying>,
    /// When the next frame was first asked for.
    asked: Option<Instant>,
    /// Direct scanout and hardware cursor, for the frame about to end.
    planes: Option<(bool, bool)>,
    /// Milliseconds it waited for the GPU.
    fence: Option<f64>,
    /// When the display last showed a new frame.
    vblank: Option<Instant>,
    panel: Option<Panel>,
    counters: OutputCounters,
}

struct Flying {
    start: Instant,
    /// Its number, and its id in the history.
    frame: u64,
    entry: u64,
    /// Begun before the one ahead of it was on the screen.
    ahead: bool,
}

struct Panel {
    buffer: MemoryRenderBuffer,
    zoom: i32,
    drawn: Instant,
}

#[derive(Default)]
pub struct Profiler {
    probe: Probe,
    tracks: HashMap<String, Track>,
    start: Option<Instant>,
    prepared: Option<Instant>,
    show_panel: bool,
    pub capture: CaptureCounters,
    history: History,
    updates: Vec<(String, u32)>,
    animating: bool,
    watch: Option<Watch>,
    on_battery: Option<bool>,
    /// Up to which entry late frames are in the log, and since when.
    logged: Option<(u64, Instant)>,
}

struct Summary {
    average: f64,
    p50: f64,
    p95: f64,
    p99: f64,
    max: f64,
}

fn summary(values: impl Iterator<Item = f64>) -> Option<Summary> {
    let mut all: Vec<f64> = values.collect();
    all.sort_by(f64::total_cmp);
    let last = all.len().checked_sub(1)?;
    let max = all[last];
    let p50 = all[last * 50 / 100];
    let p95 = all[last * 95 / 100];
    let p99 = all[last * 99 / 100];
    Some(Summary { average: all.iter().sum::<f64>() / all.len() as f64, p50, p95, p99, max })
}

impl Track {
    /// Frames in the second up to the last one.
    fn fps(&self) -> usize {
        let Some(last) = self.samples.back() else {
            return 0;
        };
        let recent = |s: &&Sample| last.at.duration_since(s.at) < Duration::from_secs(1);
        self.samples.iter().rev().take_while(recent).count()
    }

    /// Milliseconds of work a frame took, CPU and GPU together, on average
    /// over the second up to the last one.
    fn work(&self) -> Option<f64> {
        let last = self.samples.back()?.at;
        let recent = |s: &&Sample| last.duration_since(s.at) < Duration::from_secs(1);
        // What the GPU did is known a little later.
        let known =
            self.samples.iter().rev().take_while(recent).filter_map(|s| Some(s.cpu + s.gpu?));
        let cpu = self.samples.iter().rev().take_while(recent).map(|s| s.cpu);
        summary(known).or_else(|| summary(cpu)).map(|s| s.average)
    }

    fn late(&self) -> usize {
        self.samples.iter().filter(|s| s.late).count()
    }

    fn cpu(&self) -> Option<Summary> {
        summary(self.samples.iter().map(|s| s.cpu))
    }

    fn gpu(&self) -> Option<Summary> {
        summary(self.samples.iter().filter_map(|s| s.gpu))
    }

    fn blur(&self) -> Option<Summary> {
        summary(self.samples.iter().filter(|s| s.gpu.is_some()).map(|s| s.blur))
    }
}

impl Profiler {
    fn new(renderer: &mut GlesRenderer, show_panel: bool) -> Self {
        let supported = renderer.with_context(|gl| {
            // SAFETY: a static string, or null.
            let all = unsafe { gl.GetString(ffi::EXTENSIONS) };
            // SAFETY: not null, and ends with a zero.
            !all.is_null()
                && unsafe { CStr::from_ptr(all.cast()) }
                    .to_string_lossy()
                    .contains("GL_EXT_disjoint_timer_query")
        });
        let mut out = Self { show_panel, ..Self::default() };
        out.probe.0.borrow_mut().supported = supported.unwrap_or(false);
        out.watch = Watch::new(renderer);
        out
    }

    pub fn set_show_panel(&mut self, show_panel: bool) {
        self.show_panel = show_panel;
    }

    pub fn record_redraw_request(&mut self, output: &str) {
        let track = self.tracks.entry(output.to_string()).or_default();
        track.counters.redraw_requests += 1;
        track.asked.get_or_insert_with(Instant::now);
    }

    pub fn record_attempt(&mut self, output: &str) {
        self.tracks.entry(output.to_string()).or_default().counters.attempts += 1;
    }

    /// Something visible of this program has changed.
    pub fn record_update(&mut self, name: String) {
        match self.updates.iter_mut().find(|(n, _)| *n == name) {
            Some((_, count)) => *count += 1,
            None => self.updates.push((name, 1)),
        }
    }

    /// Remembers something that has just been done, and how long it took.
    pub fn record_event(&mut self, began: Instant, mut value: Value) {
        value["took_ms"] = json!((ms(began.elapsed()) * 1e3).round() / 1e3);
        self.history.event(began, value);
    }

    /// The history after an entry; see [`History::after`].
    pub fn history(&mut self, renderer: &mut GlesRenderer, since: u64) -> Value {
        if self.probe.0.borrow().supported {
            self.collect(renderer);
        }
        self.hear();
        self.history.after(since)
    }

    /// Drawing came to nothing: `event` says how.
    fn abandon(&mut self, output: &str, event: &str) {
        let track = self.tracks.entry(output.to_string()).or_default();
        track.asked = None;
        if let Some(start) = self.start {
            self.record_event(start, json!({ "event": event, "output": output }));
        }
    }

    pub fn record_unchanged(&mut self, output: &str) {
        self.abandon(output, "unchanged");
        self.start = None;
        self.prepared = None;
        self.probe.0.borrow_mut().give_up_open();
        self.tracks.entry(output.to_string()).or_default().counters.unchanged += 1;
    }

    pub fn record_failed(&mut self, output: &str) {
        self.abandon(output, "failed");
        self.start = None;
        self.prepared = None;
        self.probe.0.borrow_mut().give_up_open();
        self.tracks.entry(output.to_string()).or_default().counters.failed += 1;
    }

    /// How the frame gets to the display, and how long that had to wait for
    /// the GPU.
    pub fn record_planes(
        &mut self,
        output: &str,
        direct_scanout: bool,
        hardware_cursor: bool,
        fence: Duration,
    ) {
        let track = self.tracks.entry(output.to_string()).or_default();
        track.fence = Some(ms(fence));
        track.planes = Some((direct_scanout, hardware_cursor));
        let counters = &mut track.counters;
        if direct_scanout {
            counters.direct_scanout += 1;
        } else {
            counters.composed += 1;
        }
        if hardware_cursor {
            counters.hardware_cursor += 1;
        }
    }

    pub fn probe(&self) -> Option<Probe> {
        self.probe.0.borrow().supported.then(|| self.probe.clone())
    }

    pub fn begin(&mut self, renderer: &mut GlesRenderer, animating: bool) {
        (self.start, self.prepared) = (Some(Instant::now()), None);
        self.animating = animating;
        self.hear();
        self.log_late();
        if !self.probe.0.borrow().supported {
            return;
        }
        self.collect(renderer);
        let mut gpu = self.probe.0.borrow_mut();
        gpu.give_up_open();
        if let Ok(start) = renderer.with_context(|gl| gpu.stamp(gl)) {
            gpu.open = Some((start, Vec::new()));
        }
    }

    /// Notes what is new about the hardware.
    fn hear(&mut self) {
        let Some(watch) = &self.watch else { return };
        for told in watch.told() {
            match told {
                Told::Clock(entry, mhz) => {
                    if let Some(frame) = self.history.frame_mut(entry) {
                        frame.clock = Some((mhz, watch.fastest.unwrap_or(mhz)));
                    }
                }
                Told::Power(value) => {
                    self.on_battery = value["battery"].as_bool();
                    self.history.event(Instant::now(), value);
                }
            }
        }
    }

    /// Once a minute, if there were late frames: the history is short.
    fn log_late(&mut self) {
        let (since, began) = *self.logged.get_or_insert_with(|| (0, Instant::now()));
        if began.elapsed() < LOG {
            return;
        }
        let (end, all) = self.history.tally(since);
        self.logged = Some((end, Instant::now()));
        let list = |mut all: Vec<(&str, u32)>| {
            all.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
            let all: Vec<_> = all.iter().take(5).map(|(n, c)| format!("{n} {c}")).collect();
            all.join(", ")
        };
        for (output, tally) in all.iter().filter(|(_, t)| t.late > 0) {
            let causes = list(tally.causes.iter().map(|(n, c)| (*n, *c)).collect());
            let updates = list(tally.updates.iter().map(|(n, c)| (n.as_str(), *c)).collect());
            tracing::info!(
                "late frames on {output}: {} of {} in {} s. Causes: {causes}. Changed in them: \
                 {updates}. On battery: {}",
                tally.late,
                tally.frames,
                began.elapsed().as_secs(),
                self.on_battery.map_or("unknown", |b| if b { "yes" } else { "no" }),
            );
        }
    }

    /// Notes the GPU times that have become known.
    fn collect(&mut self, renderer: &mut GlesRenderer) {
        let results = renderer.with_context(|gl| {
            let mut gpu = self.probe.0.borrow_mut();
            gpu.compare_clocks(gl);
            gpu.collect(gl)
        });
        for (output, frame, times) in results.unwrap_or_default() {
            let track = self.tracks.get_mut(&output);
            if let Some(s) = track.and_then(|t| t.samples.iter_mut().find(|s| s.frame == frame)) {
                (s.gpu, s.blur) = (Some(times.whole), times.blur);
                if let Some(entry) = self.history.frame_mut(s.entry) {
                    (entry.gpu, entry.awaits_gpu) = (Some(times), false);
                }
            }
        }
    }

    /// What is to be drawn is known; from here on it is drawn.
    pub fn prepared(&mut self) {
        self.prepared = Some(Instant::now());
    }

    /// The frame is on its way, perhaps `ahead`: with another before it. Only
    /// the native backend learns when it is `shown`.
    pub fn end(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &str,
        refresh: Duration,
        ahead: bool,
    ) {
        let Some(start) = self.start.take() else {
            return;
        };
        let track = self.tracks.entry(output.to_string()).or_default();
        track.refresh = refresh.as_secs_f64() * 1e3;
        track.count += 1;
        track.counters.presented += 1;
        let frame = track.count;
        let since = |end: Instant| (end - start).as_secs_f64() * 1e3;
        let (cpu, prepare) = (since(Instant::now()), self.prepared.take().map_or(0.0, since));
        // Asked for again already, if by something in the frame itself.
        let asked = track.asked.take_if(|asked| *asked <= start);
        let planes = track.planes.take();
        // Refreshes go on in between, whether they show something new or not.
        let vblank = track.vblank.map(|at| start.saturating_duration_since(at));
        let phase = vblank.filter(|t| *t < STEADY && track.refresh > 0.0);
        let entry = self.history.frame(
            start,
            Frame {
                output: output.to_string(),
                cpu,
                prepare,
                awaits_gpu: self.probe.0.borrow().open.is_some(),
                refresh: track.refresh,
                phase: phase.map(|t| ms(t) % track.refresh),
                waited: asked.map(|asked| ms(start - asked)),
                // Only the native backend knows of planes, and tells later.
                awaits_screen: planes.is_some(),
                planes,
                fence: track.fence.take(),
                ahead,
                animating: self.animating,
                updates: std::mem::take(&mut self.updates),
                ..Frame::default()
            },
        );
        if !ahead {
            // Others there have been will not be shown any more.
            track.flying.clear();
        }
        track.flying.push_back(Flying { start, frame, entry, ahead });
        if track.samples.len() == KEPT {
            track.samples.pop_front();
        }
        track.samples.push_back(Sample {
            frame,
            entry,
            at: start,
            cpu,
            prepare,
            gpu: None,
            blur: 0.0,
            late: false,
        });
        let mut gpu = self.probe.0.borrow_mut();
        if let Some((first, blur)) = gpu.open.take() {
            let last = renderer.with_context(|gl| {
                let last = gpu.stamp(gl);
                // Or it would wait for the next frame, and count the pause.
                // SAFETY: takes nothing and returns nothing.
                unsafe { gl.Flush() };
                last
            });
            if let Some(watch) = &self.watch {
                watch.frame(entry);
            }
            if let Ok(last) = last {
                let output = output.to_string();
                gpu.waiting.push_back(Waiting { output, frame, start, whole: (first, last), blur });
            }
        }
    }

    /// The frame is on the screen, since `told` ago if the display says when,
    /// at its refresh number `vblank`.
    pub fn shown(&mut self, output: &str, told: Option<Duration>, vblank: Option<u32>) {
        let Some(track) = self.tracks.get_mut(output) else {
            return;
        };
        let Some(Flying { start, frame, entry, ahead }) = track.flying.pop_front() else {
            return;
        };
        // Hearing of it late does not make the frame late.
        let took = ms(start.elapsed().saturating_sub(told.unwrap_or_default()));
        // What was drawn ahead had to wait for the one before it.
        let turn = track.vblank.filter(|_| ahead);
        let turn = turn.map_or(0.0, |at| ms(at.saturating_duration_since(start)));
        let late = took - turn > LATE * track.refresh;
        track.vblank = Some(start + Duration::from_secs_f64(took / 1e3));
        if late {
            track.counters.late_total += 1;
        }
        if let Some(sample) = track.samples.iter_mut().rev().find(|s| s.frame == frame) {
            sample.late = late;
        }
        if let Some(frame) = self.history.frame_mut(entry) {
            (frame.shown, frame.awaits_screen) = (Some((took, late)), false);
            (frame.told, frame.vblank) = (told.map(ms), vblank);
            frame.turn = ahead.then_some(turn);
        }
    }

    fn stop(&mut self, renderer: &mut GlesRenderer) {
        let mut gpu = self.probe.0.borrow_mut();
        gpu.give_up_open();
        let mut all = std::mem::take(&mut gpu.unused);
        for w in gpu.waiting.drain(..) {
            all.extend([w.whole.0, w.whole.1]);
            all.extend(w.blur.into_iter().flat_map(|(a, b)| [a, b]));
        }
        // SAFETY: as many as the slice has, and all are ours.
        let _ = renderer
            .with_context(|gl| unsafe { gl.DeleteQueriesEXT(all.len() as i32, all.as_ptr()) });
    }

    pub fn report(&self) -> Value {
        let numbers = |s: Option<Summary>| {
            let round = |v: f64| (v * 100.0).round() / 100.0;
            s.map(|s| {
                json!({
                    "average": round(s.average),
                    "p50": round(s.p50),
                    "p95": round(s.p95),
                    "p99": round(s.p99),
                    "max": round(s.max),
                })
            })
        };
        let mut names: Vec<_> = self.tracks.iter().collect();
        names.sort_by_key(|(name, _)| *name);
        let outputs = names.into_iter().map(|(name, track)| {
            let c = track.counters;
            json!({
                "output": name,
                "frames": track.samples.len(),
                "fps": track.fps(),
                "late": track.late(),
                "refresh_ms": (track.refresh * 100.0).round() / 100.0,
                "cpu_ms": numbers(track.cpu()),
                "prepare_ms": numbers(summary(track.samples.iter().map(|s| s.prepare))),
                "gpu_ms": numbers(track.gpu()),
                "blur_gpu_ms": numbers(track.blur()),
                "counters": {
                    "redraw_requests": c.redraw_requests,
                    "attempts": c.attempts,
                    "unchanged": c.unchanged,
                    "presented": c.presented,
                    "failed": c.failed,
                    "late_total": c.late_total,
                    "direct_scanout": c.direct_scanout,
                    "composed": c.composed,
                    "hardware_cursor": c.hardware_cursor,
                },
            })
        });
        let cap = self.capture;
        json!({
            "outputs": outputs.collect::<Vec<_>>(),
            "capture": {
                "requests": cap.requests,
                "served_shm": cap.served_shm,
                "served_dmabuf": cap.served_dmabuf,
                "unchanged": cap.unchanged,
                "failed": cap.failed,
            },
        })
    }

    /// The panel for an output, in its lower right corner.
    pub fn panel(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &str,
        pixels: Size<i32, Physical>,
        scale: f64,
        colors: Colors,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        if !self.show_panel {
            return None;
        }
        let track = self.tracks.get_mut(output)?;
        let zoom = scale.ceil().max(1.0) as i32;
        let size = (WIDTH * zoom, HEIGHT * zoom);
        if track.panel.as_ref().is_none_or(|p| p.zoom != zoom || p.drawn.elapsed() >= REFRESH) {
            let image = track.draw(output, zoom, colors);
            // The same buffer again, or everything blurred would be redone.
            let old = track.panel.take().filter(|p| p.zoom == zoom);
            let mut buffer = old.map(|p| p.buffer).unwrap_or_else(|| {
                let normal = Transform::Normal;
                MemoryRenderBuffer::new(Fourcc::Abgr8888, size, 1, normal, None)
            });
            let _ = buffer.render().draw(|bytes| {
                bytes.copy_from_slice(&image);
                Ok::<_, ()>(vec![Rectangle::from_size(size.into())])
            });
            track.panel = Some(Panel { buffer, zoom, drawn: Instant::now() });
        }
        let gap = 12.0;
        let at = (
            pixels.w as f64 - (WIDTH as f64 + gap) * scale,
            pixels.h as f64 - (HEIGHT as f64 + gap) * scale,
        );
        let whole = Rectangle::from_size((size.0 as f64, size.1 as f64).into());
        let shown = Some((WIDTH, HEIGHT).into());
        let buffer = &track.panel.as_ref()?.buffer;
        let kind = Kind::Unspecified;
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            at,
            buffer,
            None,
            Some(whole),
            shown,
            kind,
        )
        .inspect_err(|e| tracing::warn!("profiler: {e}"))
        .ok()
    }
}

// The panel, in logical pixels.
const PAD: i32 = 14;
const BAR: i32 = 2;
const ROOM: usize = 120;
const WIDTH: i32 = 2 * PAD + BAR * ROOM as i32;
const LINE: i32 = 18;
/// Where the rows of numbers begin, and the graph ends.
const ROWS: i32 = 62;
const BOTTOM: i32 = ROWS + 2 * LINE + 14 + GRAPH;
const GRAPH: i32 = 48;
const HEIGHT: i32 = BOTTOM + 28;
const SMALL: f32 = 11.0;

/// The panel's colors, made from those of the theme.
#[derive(Clone, Copy)]
pub struct Colors {
    back: Color,
    edge: Color,
    text: Color,
    faint: Color,
    cpu: Color,
    gpu: Color,
    blur: Color,
    late: Color,
}

impl Colors {
    pub fn new(config: &Config) -> Self {
        let (back, accent) = (config.background, config.border_focused);
        let [r, g, b, _] = back;
        Self {
            back: [r, g, b, 0.93],
            edge: mix(back, accent, 0.22),
            text: mix(accent, [1.0; 4], 0.75),
            faint: mix(back, accent, 0.72),
            cpu: mix(accent, [1.0; 4], 0.35),
            gpu: mix(back, accent, 0.55),
            blur: mix(back, accent, 0.3),
            late: config.border_urgent,
        }
    }
}

impl Track {
    fn draw(&self, output: &str, zoom: i32, colors: Colors) -> Vec<u8> {
        let Colors { back, edge, text, faint, cpu, gpu, blur, late } = colors;
        let mut canvas = Canvas::new(WIDTH, HEIGHT, zoom);
        canvas.fill([0, 0, WIDTH, HEIGHT], 10.0, edge);
        canvas.fill([1, 1, WIDTH - 2, HEIGHT - 2], 9.0, back);

        let (left, right) = (PAD as f32, (WIDTH - PAD) as f32);
        let average = right - 62.0;
        let work = self.work();
        let time = work.map_or("-".into(), |ms| format!("{ms:.1}"));
        let color = if work.is_some_and(|ms| ms > self.refresh) { late } else { text };
        canvas.write(left, 33, &time, 24.0, color);
        let of = format!("of {:.1} ms", self.refresh);
        canvas.write(left + width(&time, 24.0) + 6.0, 33, &of, SMALL, faint);
        let name: String = output.chars().take(12).collect();
        canvas.write_before(right, 21, &name, SMALL, faint);
        canvas.write_before(average, 39, "avg", 9.0, faint);
        canvas.write_before(right, 39, "max ms", 9.0, faint);

        let rows =
            [("CPU", self.cpu(), cpu), ("GPU", self.gpu(), gpu), ("Blur", self.blur(), blur)];
        for (i, (name, times, color)) in (0..).zip(rows) {
            let y = ROWS - 4 + i * LINE;
            canvas.fill([PAD, y - 7, 7, 7], 3.5, color);
            canvas.write(left + 14.0, y, name, SMALL, faint);
            // The refresh is what the longest must not reach.
            let number = |time: f64| format!("{:.1}", time.max(0.0));
            let (mean, longest) = match &times {
                Some(s) => (number(s.average), number(s.max)),
                None => ("-".into(), "-".into()),
            };
            let slow = times.is_some_and(|s| s.max > self.refresh);
            canvas.write_before(average, y, &mean, SMALL, text);
            canvas.write_before(right, y, &longest, SMALL, if slow { late } else { text });
        }

        // CPU and GPU time of each frame, the shorter one in front. The line
        // is the time from one refresh to the next.
        let height = |ms: f64| {
            let part = ms / self.refresh.max(0.1) * (GRAPH as f64 * 0.75);
            (part.round() as i32).clamp(1, GRAPH)
        };
        let limit = BOTTOM - height(self.refresh);
        for x in (PAD..WIDTH - PAD).step_by(6) {
            canvas.fill([x, limit, 3, 1], 0.0, edge);
        }
        let skipped = self.samples.len().saturating_sub(ROOM);
        // New frames come in on the right.
        let first = WIDTH - PAD - BAR * (self.samples.len() - skipped) as i32;
        for (i, s) in (0..).zip(self.samples.iter().skip(skipped)) {
            let mut bars = [(s.cpu, cpu), (s.gpu.unwrap_or(0.0), gpu)];
            bars.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (ms, color) in bars {
                let color = if s.late || ms > self.refresh { late } else { color };
                let h = height(ms);
                canvas.fill([first + i * BAR, BOTTOM - h, BAR, h], 0.0, color);
            }
        }

        let y = HEIGHT - 11;
        canvas.write(left, y, &format!("{} frames", self.samples.len()), 10.0, faint);
        let missed = self.late();
        let color = if missed > 0 { late } else { faint };
        canvas.write_before(right, y, &format!("{missed} late"), 10.0, color);
        canvas.bytes
    }
}

impl State {
    /// For [`Self::note`]; nothing while the profiler is off.
    pub fn stopwatch(&self) -> Option<Instant> {
        self.profiler.is_some().then(Instant::now)
    }

    /// Tells the profiler what was done since `began`.
    pub fn note(&mut self, began: Option<Instant>, what: impl FnOnce() -> Value) {
        if let (Some(profiler), Some(began)) = (&mut self.profiler, began) {
            profiler.record_event(began, what());
        }
    }

    /// The same, unless it was over in no time.
    pub fn note_if_long(&mut self, began: Option<Instant>, event: &str) {
        let long = began.filter(|b| b.elapsed() > Duration::from_micros(500));
        self.note(long, || json!({ "event": event }));
    }

    /// Tells the profiler whose window, or bar and the like, has changed.
    pub fn note_update(&mut self, root: &WlSurface) {
        if self.profiler.is_none() {
            return;
        }
        let window = self.window_id(root).and_then(|id| self.windows.get(&id));
        let name = match window {
            Some(mapped) => mapped.window.toplevel().and_then(|t| identity(t).0),
            None => self.layer_for(root).map(|(layer, _)| layer.namespace().to_string()),
        };
        if let Some(profiler) = &mut self.profiler {
            profiler.record_update(name.unwrap_or_else(|| "other".into()));
        }
    }

    /// Shows or hides the panel, until the configuration says something new.
    /// If it is configured to measure, it goes on doing so meanwhile.
    pub fn switch_profiler(&mut self, switch: Switch) {
        let shown = self.profiler.as_ref().is_some_and(|p| p.show_panel);
        self.profiler_forced = Some(match switch {
            Switch::On => true,
            Switch::Off => false,
            Switch::Toggle => !shown,
        });
        self.apply_profiler();
    }

    /// Starts or stops it, as configured or set by hand.
    pub fn apply_profiler(&mut self) {
        let config = &self.settings.current;
        let show_panel = self.profiler_forced.unwrap_or(config.profiler_panel);
        let on = config.profiler || show_panel;
        if on {
            match &mut self.profiler {
                Some(profiler) => profiler.set_show_panel(show_panel),
                None => self.profiler = Some(Profiler::new(self.backend.renderer(), show_panel)),
            }
        } else if let Some(mut old) = self.profiler.take() {
            old.stop(self.backend.renderer());
        }
        self.queue_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_late_by_the_time_of_the_display() {
        let mut profiler = Profiler::default();
        let ago = |t| Instant::now().checked_sub(Duration::from_millis(t)).unwrap();
        // Begun 40 ms ago; on the screen for 24 ms, and for 2 ms.
        for (told, late) in [(24, false), (2, true)] {
            let start = ago(40);
            let frame = Frame { awaits_screen: true, ..Frame::default() };
            let entry = profiler.history.frame(start, frame);
            let track = profiler.tracks.entry("A".into()).or_default();
            track.refresh = 16.67;
            track.flying = [Flying { start, frame: entry, entry, ahead: false }].into();
            let (cpu, prepare, gpu, blur) = (1.0, 0.0, None, 0.0);
            let sample =
                Sample { frame: entry, entry, at: start, cpu, prepare, gpu, blur, late: false };
            track.samples.push_back(sample);
            profiler.shown("A", Some(Duration::from_millis(told)), Some(7));
            let frame = profiler.history.frame_mut(entry).unwrap();
            let (took, is_late) = frame.shown.unwrap();
            assert_eq!((is_late, frame.vblank, frame.awaits_screen), (late, Some(7), false));
            assert!((took - (40 - told) as f64).abs() < 5.0, "{took}");
            assert_eq!(frame.told, Some(told as f64));
        }
        assert_eq!(profiler.tracks["A"].counters.late_total, 1);
    }

    #[test]
    fn frames_drawn_ahead_are_late_only_after_their_turn() {
        let mut profiler = Profiler::default();
        let ago = |t| Instant::now().checked_sub(Duration::from_millis(t)).unwrap();
        // Begun at 0 and 17, shown at 34 and at 50 or 67 ms, that is, 80 ago.
        for (second, late) in [(50, false), (67, true)] {
            let track = profiler.tracks.entry("A".into()).or_default();
            track.refresh = 16.67;
            let mut entries = Vec::new();
            for (at, ahead) in [(0, false), (17, true)] {
                let start = ago(80 - at);
                let frame = Frame { ahead, refresh: 16.67, ..Frame::default() };
                let entry = profiler.history.frame(start, frame);
                track.flying.push_back(Flying { start, frame: entry, entry, ahead });
                entries.push(entry);
            }
            profiler.shown("A", Some(Duration::from_millis(80 - 34)), None);
            profiler.shown("A", Some(Duration::from_millis(80 - second)), None);
            assert!(profiler.history.frame_mut(entries[0]).unwrap().shown.unwrap().1);
            let frame = profiler.history.frame_mut(entries[1]).unwrap();
            assert_eq!(frame.shown.unwrap().1, late);
            assert!((frame.turn.unwrap() - 17.0).abs() < 5.0);
        }
    }

    #[test]
    fn numbers_and_panel() {
        let s = summary((1..=100).map(f64::from)).unwrap();
        assert_eq!((s.average, s.p50, s.p95, s.p99, s.max), (50.5, 50.0, 95.0, 99.0, 100.0));
        assert!(summary(std::iter::empty()).is_none());

        let mut profiler = Profiler::default();
        profiler.record_redraw_request("eDP-1");
        profiler.record_attempt("eDP-1");
        profiler.record_unchanged("eDP-1");
        profiler.record_attempt("eDP-1");
        profiler.record_planes("eDP-1", true, true, Duration::ZERO);
        profiler.capture.requests += 2;
        profiler.capture.served_shm += 1;
        profiler.capture.unchanged += 1;
        let report = profiler.report();
        let c = &report["outputs"][0]["counters"];
        assert_eq!(c["redraw_requests"], 1);
        assert_eq!(c["attempts"], 2);
        assert_eq!(c["unchanged"], 1);
        assert_eq!(c["direct_scanout"], 1);
        assert_eq!(c["hardware_cursor"], 1);
        assert_eq!(report["capture"]["served_shm"], 1);
        assert_eq!(report["capture"]["unchanged"], 1);

        let mut track = Track { refresh: 10.0, ..Track::default() };
        let now = Instant::now();
        for i in 0..KEPT as u64 {
            let at = now + Duration::from_millis(10 * i);
            // Far too slow, now and then: must stay inside the panel.
            let cpu = if i % 50 == 0 { 900.0 } else { 2.0 };
            let late = cpu > 10.0;
            let gpu = Some(3.0);
            track.samples.push_back(Sample {
                frame: i,
                entry: 0,
                at,
                cpu,
                prepare: 1.0,
                gpu,
                blur: 1.0,
                late,
            });
        }
        assert_eq!((track.fps(), track.late()), (100, 5));
        // Of the last 100 frames, two took 900 ms and the others 2, plus 3.
        assert!((track.work().unwrap() - 22.96).abs() < 1e-9);
        track.samples.back_mut().unwrap().gpu = None;
        assert!((track.work().unwrap() - 2291.0 / 99.0).abs() < 1e-9);
        assert!(Track::default().work().is_none());
        let colors = Colors {
            back: [0.0, 0.0, 0.0, 1.0],
            edge: [0.2, 0.2, 0.2, 1.0],
            text: [1.0; 4],
            faint: [0.6, 0.6, 0.6, 1.0],
            cpu: [0.0, 1.0, 0.0, 1.0],
            gpu: [0.0, 0.0, 1.0, 1.0],
            blur: [0.0, 1.0, 1.0, 1.0],
            late: [1.0, 0.0, 0.0, 1.0],
        };
        for zoom in [1, 2, 3] {
            let image = track.draw("an-output-with-a-very-long-name", zoom, colors);
            assert_eq!(image.len(), (WIDTH * HEIGHT * zoom * zoom * 4) as usize);
            let has = |c: Color| image.as_chunks().0.contains(&c.map(|v| (v * 255.0) as u8));
            assert!(has(colors.cpu) && has(colors.gpu) && has(colors.blur) && has(colors.late));
            assert!(has(colors.back) && has(colors.edge));
            assert_eq!(image[3], 0, "the corners are round");
        }
        if let Some(path) = std::env::var_os("PANEL_IMAGE") {
            std::fs::write(path, track.draw("eDP-1", 2, colors)).unwrap();
        }
    }
}
