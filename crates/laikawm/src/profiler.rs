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
    utils::{Physical, Rectangle, Size, Transform},
};

use crate::state::State;

/// How many frames the numbers are about.
const KEPT: usize = 240;
/// How often the panel changes, at most.
const REFRESH: Duration = Duration::from_millis(500);
/// Frames shown later than this many refreshes after they were begun have
/// missed one. A frame begun just before a refresh rightly takes the next.
const LATE: f64 = 1.5;

/// Pairs of GPU timestamps, before and after something.
type Span = (GLuint, GLuint);

struct Waiting {
    output: String,
    frame: u64,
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

    fn give_up_open(&mut self) {
        if let Some((start, blur)) = self.open.take() {
            self.unused.push(start);
            self.unused.extend(blur.into_iter().flat_map(|(a, b)| [a, b]));
        }
    }

    /// Results that have arrived: output, frame, and milliseconds in all and
    /// for blur. Never waits.
    fn collect(&mut self, gl: &Gles2) -> Vec<(String, u64, f64, f64)> {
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
            let Some(done) = self.waiting.pop_front() else { break };
            let read = |query| {
                let mut time = 0;
                // SAFETY: as above. Earlier queries are ready before later ones.
                unsafe { gl.GetQueryObjecti64vEXT(query, ffi::QUERY_RESULT, &mut time) };
                time
            };
            let length = |(a, b): Span| (read(b) - read(a)).max(0) as f64 / 1e6;
            let blur = done.blur.iter().map(|span| length(*span)).sum();
            out.push((done.output, done.frame, length(done.whole), blur));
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
    at: Instant,
    /// Milliseconds. `cpu` includes `prepare`.
    cpu: f64,
    prepare: f64,
    gpu: Option<f64>,
    blur: f64,
    late: bool,
}

#[derive(Default)]
struct Track {
    samples: VecDeque<Sample>,
    count: u64,
    /// Milliseconds between refreshes.
    refresh: f64,
    /// Started, but not on the screen yet.
    flying: Option<Instant>,
    panel: Option<Panel>,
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
}

struct Summary {
    average: f64,
    p95: f64,
    max: f64,
}

fn summary(values: impl Iterator<Item = f64>) -> Option<Summary> {
    let mut all: Vec<f64> = values.collect();
    all.sort_by(f64::total_cmp);
    let max = *all.last()?;
    let p95 = all[(all.len() - 1) * 95 / 100];
    Some(Summary { average: all.iter().sum::<f64>() / all.len() as f64, p95, max })
}

impl Track {
    /// Frames in the second up to the last one.
    fn fps(&self) -> usize {
        let Some(last) = self.samples.back() else { return 0 };
        let recent = |s: &&Sample| last.at.duration_since(s.at) < Duration::from_secs(1);
        self.samples.iter().rev().take_while(recent).count()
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
    fn new(renderer: &mut GlesRenderer) -> Self {
        let supported = renderer.with_context(|gl| {
            // SAFETY: a static string, or null.
            let all = unsafe { gl.GetString(ffi::EXTENSIONS) };
            // SAFETY: not null, and ends with a zero.
            !all.is_null()
                && unsafe { CStr::from_ptr(all.cast()) }
                    .to_string_lossy()
                    .contains("GL_EXT_disjoint_timer_query")
        });
        let out = Self::default();
        out.probe.0.borrow_mut().supported = supported.unwrap_or(false);
        out
    }

    pub fn probe(&self) -> Option<Probe> {
        self.probe.0.borrow().supported.then(|| self.probe.clone())
    }

    pub fn begin(&mut self, renderer: &mut GlesRenderer) {
        (self.start, self.prepared) = (Some(Instant::now()), None);
        let mut gpu = self.probe.0.borrow_mut();
        if !gpu.supported {
            return;
        }
        gpu.give_up_open();
        let results = renderer.with_context(|gl| {
            let results = gpu.collect(gl);
            let start = gpu.stamp(gl);
            gpu.open = Some((start, Vec::new()));
            results
        });
        for (output, frame, whole, blur) in results.unwrap_or_default() {
            let track = self.tracks.get_mut(&output);
            if let Some(s) = track.and_then(|t| t.samples.iter_mut().find(|s| s.frame == frame)) {
                (s.gpu, s.blur) = (Some(whole), blur);
            }
        }
    }

    /// What is to be drawn is known; from here on it is drawn.
    pub fn prepared(&mut self) {
        self.prepared = Some(Instant::now());
    }

    /// The frame is on its way. Only the native backend learns when it is
    /// `shown`.
    pub fn end(&mut self, renderer: &mut GlesRenderer, output: &str, refresh: Duration) {
        let Some(start) = self.start.take() else { return };
        let track = self.tracks.entry(output.to_string()).or_default();
        track.refresh = refresh.as_secs_f64() * 1e3;
        track.count += 1;
        track.flying = Some(start);
        let frame = track.count;
        let since = |end: Instant| (end - start).as_secs_f64() * 1e3;
        if track.samples.len() == KEPT {
            track.samples.pop_front();
        }
        track.samples.push_back(Sample {
            frame,
            at: start,
            cpu: since(Instant::now()),
            prepare: self.prepared.take().map_or(0.0, since),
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
            if let Ok(last) = last {
                let output = output.to_string();
                gpu.waiting.push_back(Waiting { output, frame, whole: (first, last), blur });
            }
        }
    }

    pub fn shown(&mut self, output: &str) {
        let Some(track) = self.tracks.get_mut(output) else { return };
        let Some(start) = track.flying.take() else { return };
        let late = start.elapsed().as_secs_f64() * 1e3 > LATE * track.refresh;
        if let Some(sample) = track.samples.back_mut() {
            sample.late = late;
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
                json!({ "average": round(s.average), "p95": round(s.p95), "max": round(s.max) })
            })
        };
        let mut names: Vec<_> = self.tracks.iter().collect();
        names.sort_by_key(|(name, _)| *name);
        let outputs = names.into_iter().map(|(name, track)| {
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
            })
        });
        json!({ "outputs": outputs.collect::<Vec<_>>() })
    }

    /// The panel for an output, in its lower right corner.
    pub fn panel(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &str,
        pixels: Size<i32, Physical>,
        scale: f64,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let track = self.tracks.get_mut(output)?;
        let zoom = scale.ceil().max(1.0) as i32;
        let size = (WIDTH * zoom, HEIGHT * zoom);
        if track.panel.as_ref().is_none_or(|p| p.zoom != zoom || p.drawn.elapsed() >= REFRESH) {
            let image = track.draw(output, zoom);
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
const WIDTH: i32 = 268;
const LINE: i32 = 18;
const GRAPH: i32 = 40;
const HEIGHT: i32 = 5 * LINE + GRAPH + 20;
const BAR: i32 = 2;

const TEXT: [u8; 4] = [230, 230, 230, 255];
const GOOD: [u8; 4] = [110, 190, 120, 255];
const BAD: [u8; 4] = [235, 90, 80, 255];
const LIMIT: [u8; 4] = [150, 150, 150, 255];

struct Canvas {
    bytes: Vec<u8>,
    zoom: i32,
}

impl Canvas {
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
        let z = self.zoom;
        for row in y.max(0) * z..(y + h).min(HEIGHT) * z {
            let at = |x: i32| ((row * WIDTH * z + x.clamp(0, WIDTH) * z) * 4) as usize;
            for pixel in self.bytes[at(x)..at(x + w)].as_chunks_mut().0 {
                *pixel = color;
            }
        }
    }

    fn write(&mut self, x: i32, y: i32, text: &str, color: [u8; 4]) {
        for (i, c) in (0..).zip(text.chars()) {
            for (column, bits) in (0..).zip(glyph(c)) {
                for row in (0..7).filter(|row| bits >> row & 1 == 1) {
                    self.fill(x + 12 * i + 2 * column, y + 2 * row, 2, 2, color);
                }
            }
        }
    }
}

impl Track {
    fn draw(&self, output: &str, zoom: i32) -> Vec<u8> {
        let bytes = [0, 0, 0, 215].repeat((WIDTH * HEIGHT * zoom * zoom) as usize);
        let mut canvas = Canvas { bytes, zoom };
        let times = |name: &str, s: Option<Summary>| match s {
            Some(s) => format!("{name:<4}{:>5.1} MS MAX{:>5.1}", s.average, s.max),
            None => format!("{name:<4}    -"),
        };
        let lines = [
            format!("{:<12}{:>4} FPS", output.chars().take(12).collect::<String>(), self.fps()),
            times("CPU", self.cpu()),
            times("GPU", self.gpu()),
            times("BLUR", self.blur()),
            format!("LATE {} OF {}", self.late(), self.samples.len()),
        ];
        for (i, line) in (0..).zip(&lines) {
            let color = if i == 4 && self.late() > 0 { BAD } else { TEXT };
            canvas.write(8, 8 + i * LINE, line, color);
        }
        // Each frame's CPU or GPU time, whichever is longer. The line is the
        // time from one refresh to the next, which it should not reach.
        let bottom = HEIGHT - 8;
        let height = |ms: f64| {
            let part = ms / self.refresh.max(0.1) * (GRAPH as f64 * 0.75);
            (part.round() as i32).clamp(1, GRAPH)
        };
        let room = ((WIDTH - 16) / BAR) as usize;
        for (i, s) in (0..).zip(self.samples.iter().skip(self.samples.len().saturating_sub(room))) {
            let ms = s.cpu.max(s.gpu.unwrap_or(0.0));
            let color = if s.late || ms > self.refresh { BAD } else { GOOD };
            canvas.fill(8 + i * BAR, bottom - height(ms), BAR, height(ms), color);
        }
        canvas.fill(8, bottom - height(self.refresh), WIDTH - 16, 1, LIMIT);
        canvas.bytes
    }
}

/// Columns of a 5 by 7 letter, from the left; the lowest bit is on top.
fn glyph(c: char) -> [u8; 5] {
    match c.to_ascii_uppercase() {
        '0' => [0x3e, 0x51, 0x49, 0x45, 0x3e],
        '1' => [0x00, 0x42, 0x7f, 0x40, 0x00],
        '2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        '3' => [0x21, 0x41, 0x45, 0x4b, 0x31],
        '4' => [0x18, 0x14, 0x12, 0x7f, 0x10],
        '5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        '6' => [0x3c, 0x4a, 0x49, 0x49, 0x30],
        '7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        '8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        '9' => [0x06, 0x49, 0x49, 0x29, 0x1e],
        'A' => [0x7e, 0x11, 0x11, 0x11, 0x7e],
        'B' => [0x7f, 0x49, 0x49, 0x49, 0x36],
        'C' => [0x3e, 0x41, 0x41, 0x41, 0x22],
        'D' => [0x7f, 0x41, 0x41, 0x22, 0x1c],
        'E' => [0x7f, 0x49, 0x49, 0x49, 0x41],
        'F' => [0x7f, 0x09, 0x09, 0x09, 0x01],
        'G' => [0x3e, 0x41, 0x49, 0x49, 0x7a],
        'H' => [0x7f, 0x08, 0x08, 0x08, 0x7f],
        'I' => [0x00, 0x41, 0x7f, 0x41, 0x00],
        'J' => [0x20, 0x40, 0x41, 0x3f, 0x01],
        'K' => [0x7f, 0x08, 0x14, 0x22, 0x41],
        'L' => [0x7f, 0x40, 0x40, 0x40, 0x40],
        'M' => [0x7f, 0x02, 0x0c, 0x02, 0x7f],
        'N' => [0x7f, 0x04, 0x08, 0x10, 0x7f],
        'O' => [0x3e, 0x41, 0x41, 0x41, 0x3e],
        'P' => [0x7f, 0x09, 0x09, 0x09, 0x06],
        'Q' => [0x3e, 0x41, 0x51, 0x21, 0x5e],
        'R' => [0x7f, 0x09, 0x19, 0x29, 0x46],
        'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        'T' => [0x01, 0x01, 0x7f, 0x01, 0x01],
        'U' => [0x3f, 0x40, 0x40, 0x40, 0x3f],
        'V' => [0x1f, 0x20, 0x40, 0x20, 0x1f],
        'W' => [0x3f, 0x40, 0x38, 0x40, 0x3f],
        'X' => [0x63, 0x14, 0x08, 0x14, 0x63],
        'Y' => [0x07, 0x08, 0x70, 0x08, 0x07],
        'Z' => [0x61, 0x51, 0x49, 0x45, 0x43],
        '-' => [0x08, 0x08, 0x08, 0x08, 0x08],
        '.' => [0x00, 0x60, 0x60, 0x00, 0x00],
        _ => [0; 5],
    }
}

impl State {
    /// Starts or stops it, as configured.
    pub fn apply_profiler(&mut self) {
        let on = self.settings.current.profiler;
        if on && self.profiler.is_none() {
            self.profiler = Some(Profiler::new(self.backend.renderer()));
        } else if !on && let Some(mut old) = self.profiler.take() {
            old.stop(self.backend.renderer());
        }
        self.queue_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_panel() {
        let s = summary((1..=100).map(f64::from)).unwrap();
        assert_eq!((s.average, s.p95, s.max), (50.5, 95.0, 100.0));
        assert!(summary(std::iter::empty()).is_none());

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
                at,
                cpu,
                prepare: 1.0,
                gpu,
                blur: 1.0,
                late,
            });
        }
        assert_eq!((track.fps(), track.late()), (100, 5));
        for zoom in [1, 2, 3] {
            let image = track.draw("an-output-with-a-very-long-name", zoom);
            assert_eq!(image.len(), (WIDTH * HEIGHT * zoom * zoom * 4) as usize);
            let has = |color: [u8; 4]| image.as_chunks().0.contains(&color);
            assert!(has(TEXT) && has(GOOD) && has(BAD) && has(LIMIT));
        }
    }
}
