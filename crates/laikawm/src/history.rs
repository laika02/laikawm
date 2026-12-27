//! What the profiler remembers one by one: every frame, and what happened
//! between them. For programs to read; the panel does not use it.

use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use smithay::utils::{Clock, Monotonic};

/// About five minutes at 60 frames a second.
const KEPT: usize = 20_000;
/// In one reply, which has to fit the socket's buffer.
const PAGE: usize = 200;
/// A frame whose times are not all known by then stays as it is.
const PATIENCE: Duration = Duration::from_secs(1);

fn now() -> Duration {
    Clock::<Monotonic>::new().now().into()
}

fn round(ms: f64) -> f64 {
    (ms * 1000.0).round() / 1000.0
}

pub fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}

/// The kernel wants a frame a little before the refresh that is to show it.
const MARGIN: f64 = 0.5;

/// What the GPU did for a frame, in milliseconds.
#[derive(Clone, Copy, Default)]
pub struct Gpu {
    pub whole: f64,
    pub blur: f64,
    /// When it began and finished, from the beginning of the frame.
    pub span: Option<(f64, f64)>,
}

/// One frame. Times are in milliseconds.
#[derive(Default)]
pub struct Frame {
    pub output: String,
    pub cpu: f64,
    pub prepare: f64,
    /// Once it has told.
    pub gpu: Option<Gpu>,
    /// The GPU's clock while it drew this, and the highest it has, in MHz.
    pub clock: Option<(f64, f64)>,
    /// From the last refresh of the display until it was begun.
    pub phase: Option<f64>,
    pub awaits_gpu: bool,
    pub refresh: f64,
    /// From the first wish for this frame until it was begun.
    pub waited: Option<f64>,
    /// From its beginning until it was on the screen, and whether that is late.
    pub shown: Option<(f64, bool)>,
    /// Of the CPU time, how long the GPU was waited for before the image could
    /// be handed to the display.
    pub fence: Option<f64>,
    /// From being on the screen until we heard of it.
    pub told: Option<f64>,
    /// The display's count of refreshes when it was shown.
    pub vblank: Option<u32>,
    pub awaits_screen: bool,
    /// Direct scanout and hardware cursor.
    pub planes: Option<(bool, bool)>,
    /// It was begun while another was on its way to the screen.
    pub ahead: bool,
    /// Then from its beginning until that one was there.
    pub turn: Option<f64>,
    pub animating: bool,
    /// Who has changed something visible since the frame before, how often.
    pub updates: Vec<(String, u32)>,
}

impl Frame {
    /// How long it had until the next refresh that could show it.
    fn deadline(&self) -> Option<f64> {
        if self.ahead {
            return self.turn.map(|turn| turn + self.refresh);
        }
        self.phase.map(|phase| self.refresh - phase)
    }

    /// Why it is late, if it is: what took the most time, as far as is known.
    pub fn cause(&self) -> Option<&'static str> {
        self.shown.filter(|(_, late)| *late)?;
        let known = self.deadline().zip(self.gpu).and_then(|(d, g)| Some((d, g, g.span?)));
        let Some((deadline, gpu, (began, done))) = known else {
            return Some("unknown");
        };
        let in_time = |ready: f64| ready <= deadline - MARGIN;
        if in_time(done.max(self.cpu)) {
            return Some("display");
        }
        let cpu = self.cpu - self.fence.unwrap_or(0.0);
        let queue = began - cpu;
        if cpu >= queue.max(gpu.whole) {
            return Some("cpu");
        }
        if queue >= gpu.whole {
            return Some("gpu-queue");
        }
        // As if all of its work got faster along with the clock.
        let spared = self.clock.map_or(0.0, |(mhz, most)| gpu.whole * (1.0 - mhz / most).max(0.0));
        Some(if in_time(done - spared) { "gpu-clock" } else { "gpu" })
    }
}

/// How an output did for a while.
#[derive(Default)]
pub struct Tally {
    pub frames: u32,
    pub late: u32,
    pub causes: BTreeMap<&'static str, u32>,
    /// What had changed in the late ones.
    pub updates: BTreeMap<String, u32>,
}

impl Tally {
    fn add(&mut self, frame: &Frame) {
        self.frames += 1;
        let Some(cause) = frame.cause() else { return };
        self.late += 1;
        *self.causes.entry(cause).or_default() += 1;
        for (name, _) in &frame.updates {
            *self.updates.entry(name.clone()).or_default() += 1;
        }
    }
}

enum What {
    Frame(Box<Frame>),
    Event(Value),
}

struct Entry {
    at: Duration,
    what: What,
}

impl Entry {
    fn is_settled(&self, now: Duration) -> bool {
        match &self.what {
            What::Frame(f) if f.awaits_gpu || f.awaits_screen => {
                now.saturating_sub(self.at) > PATIENCE
            }
            _ => true,
        }
    }

    fn json(&self, id: u64) -> Value {
        let mut out = match &self.what {
            What::Event(value) => value.clone(),
            What::Frame(f) => json!({
                "event": "frame",
                "output": f.output,
                "cpu_ms": round(f.cpu),
                "prepare_ms": round(f.prepare),
                "gpu_ms": f.gpu.map(|g| round(g.whole)),
                "blur_gpu_ms": f.gpu.map(|g| round(g.blur)),
                "gpu_began_ms": f.gpu.and_then(|g| g.span).map(|s| round(s.0)),
                "gpu_done_ms": f.gpu.and_then(|g| g.span).map(|s| round(s.1)),
                "gpu_mhz": f.clock.map(|c| c.0),
                "since_vblank_ms": f.phase.map(round),
                "deadline_ms": f.deadline().map(round),
                "waited_ms": f.waited.map(round),
                "shown_ms": f.shown.map(|s| round(s.0)),
                "late": f.shown.map(|s| s.1),
                "cause": f.cause(),
                "fence_ms": f.fence.map(round),
                "told_ms": f.told.map(round),
                "vblank": f.vblank,
                "refresh_ms": round(f.refresh),
                "direct_scanout": f.planes.map(|p| p.0),
                "hardware_cursor": f.planes.map(|p| p.1),
                "ahead": f.ahead,
                "animating": f.animating,
                "updates": f.updates.iter().cloned().collect::<BTreeMap<_, _>>(),
            }),
        };
        out["id"] = json!(id);
        out["at_ms"] = json!(round(ms(self.at)));
        out
    }
}

#[derive(Default)]
pub struct History {
    entries: VecDeque<Entry>,
    /// How many there have been. Ids start at 1, without gaps.
    last: u64,
}

impl History {
    fn add(&mut self, began: Instant, what: What) -> u64 {
        if self.entries.len() == KEPT {
            self.entries.pop_front();
        }
        self.entries.push_back(Entry { at: now().saturating_sub(began.elapsed()), what });
        self.last += 1;
        self.last
    }

    pub fn frame(&mut self, began: Instant, frame: Frame) -> u64 {
        self.add(began, What::Frame(Box::new(frame)))
    }

    /// Something else, an object with its name as `event`.
    pub fn event(&mut self, began: Instant, value: Value) {
        self.add(began, What::Event(value));
    }

    pub fn frame_mut(&mut self, id: u64) -> Option<&mut Frame> {
        let gone = self.last - self.entries.len() as u64;
        let index = id.checked_sub(gone + 1)?;
        match &mut self.entries.get_mut(index as usize)?.what {
            What::Frame(frame) => Some(frame),
            What::Event(_) => None,
        }
    }

    /// Sums up the frames after the entry `since`, and tells where that ends.
    pub fn tally(&self, since: u64) -> (u64, BTreeMap<String, Tally>) {
        let gone = self.last - self.entries.len() as u64;
        let first = since.clamp(gone, self.last);
        let (now, mut end) = (now(), first);
        let mut out = BTreeMap::<String, Tally>::new();
        for entry in self.entries.iter().skip((first - gone) as usize) {
            if !entry.is_settled(now) {
                break;
            }
            end += 1;
            if let What::Frame(frame) = &entry.what {
                out.entry(frame.output.clone()).or_default().add(frame);
            }
        }
        (end, out)
    }

    /// A page of what came after the entry `since`, up to the first frame
    /// that is still under way.
    pub fn after(&self, since: u64) -> Value {
        let gone = self.last - self.entries.len() as u64;
        let since = since.min(self.last);
        let first = since.max(gone);
        let now = now();
        let page: Vec<_> = (first + 1..)
            .zip(self.entries.iter().skip((first - gone) as usize))
            .take_while(|(_, e)| e.is_settled(now))
            .take(PAGE)
            .map(|(id, e)| e.json(id))
            .collect();
        json!({
            "next": first + page.len() as u64,
            "more": page.len() == PAGE,
            "lost": first - since,
            "entries": page,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_frames_have_a_cause() {
        // Begun 4 ms after a refresh, so 12.67 before the next.
        let frame = |cpu: f64, began: f64, whole: f64, mhz: f64| Frame {
            output: "A".into(),
            cpu,
            gpu: Some(Gpu { whole, blur: 0.0, span: Some((began, began + whole)) }),
            clock: Some((mhz, 1300.0)),
            phase: Some(4.0),
            refresh: 16.67,
            shown: Some((29.3, true)),
            updates: vec![("app".into(), 1)],
            ..Frame::default()
        };
        assert_eq!(frame(1.0, 1.0, 5.0, 300.0).cause(), Some("display"));
        assert_eq!(frame(14.0, 14.0, 3.0, 300.0).cause(), Some("cpu"));
        assert_eq!(frame(1.0, 11.0, 4.0, 300.0).cause(), Some("gpu-queue"));
        assert_eq!(frame(1.0, 1.0, 13.0, 300.0).cause(), Some("gpu-clock"));
        assert_eq!(frame(1.0, 1.0, 13.0, 1300.0).cause(), Some("gpu"));
        assert_eq!(frame(1.0, 1.0, 40.0, 650.0).cause(), Some("gpu"), "not even then");
        let odd = |change: fn(&mut Frame)| {
            let mut frame = frame(1.0, 1.0, 13.0, 300.0);
            change(&mut frame);
            frame.cause()
        };
        assert_eq!(odd(|f| f.clock = None), Some("gpu"));
        assert_eq!(odd(|f| f.phase = None), Some("unknown"));
        assert_eq!(odd(|f| f.gpu = None), Some("unknown"));
        assert_eq!(odd(|f| f.shown = Some((12.0, false))), None);
        assert_eq!(odd(|f| f.shown = None), None);
        assert_eq!(odd(|f| (f.ahead, f.turn) = (true, Some(2.0))), Some("display"));
        // Waiting for the GPU is not work of the CPU.
        assert_eq!(odd(|f| (f.cpu, f.fence) = (14.0, Some(13.0))), Some("gpu-clock"));

        let mut history = History::default();
        let start = Instant::now();
        history.event(start, json!({ "event": "one" }));
        history.frame(start, frame(1.0, 1.0, 13.0, 300.0));
        history.frame(start, frame(1.0, 11.0, 4.0, 300.0));
        history.frame(start, Frame { output: "A".into(), ..Frame::default() });
        history.frame(start, Frame { awaits_screen: true, ..Frame::default() });
        let (end, all) = history.tally(0);
        assert_eq!((end, all.len()), (4, 1));
        assert_eq!((all["A"].frames, all["A"].late, all["A"].updates["app"]), (3, 2, 2));
        assert_eq!(all["A"].causes, [("gpu-clock", 1), ("gpu-queue", 1)].into());
        let (end, all) = history.tally(end);
        assert_eq!((end, all.len()), (4, 0));
    }

    #[test]
    fn pages_wait_for_frames_and_tell_what_is_lost() {
        let mut history = History::default();
        let start = Instant::now();
        history.event(start, json!({ "event": "one" }));
        let frame = Frame { awaits_gpu: true, awaits_screen: true, ..Frame::default() };
        let id = history.frame(start, frame);
        history.event(start, json!({ "event": "three" }));
        let page = history.after(0);
        assert_eq!((&page["next"], &page["more"]), (&json!(1), &json!(false)));
        assert_eq!(page["entries"][0]["event"], "one");

        let frame = history.frame_mut(id).unwrap();
        (frame.gpu, frame.awaits_gpu) = (Some(Gpu { whole: 2.0, blur: 0.5, span: None }), false);
        assert_eq!(history.after(1)["entries"], json!([]), "not on the screen yet");
        let frame = history.frame_mut(id).unwrap();
        (frame.shown, frame.awaits_screen) = (Some((30.0, true)), false);
        let page = history.after(1);
        assert_eq!(page["next"], 3);
        assert_eq!(
            (&page["entries"][0]["late"], &page["entries"][0]["id"]),
            (&json!(true), &json!(2))
        );
        assert!(history.frame_mut(1).is_none() && history.frame_mut(9).is_none());

        // One that never comes to the screen does not hold up the others.
        let Some(long_ago) = start.checked_sub(PATIENCE * 2) else { return };
        history.frame(long_ago, Frame { awaits_screen: true, ..Frame::default() });
        assert_eq!(history.after(3)["next"], 4);

        for _ in 0..KEPT {
            history.event(start, json!({ "event": "more" }));
        }
        let page = history.after(1);
        assert_eq!((&page["lost"], &page["more"]), (&json!(3), &json!(true)));
        assert_eq!(page["entries"].as_array().unwrap().len(), PAGE);
        assert_eq!(page["entries"][0]["id"], 5);
        assert!(history.frame_mut(id).is_none(), "gone");
        assert_eq!(history.after(u64::MAX)["next"], json!(KEPT + 4));
    }
}
