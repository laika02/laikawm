//! What the profiler remembers one by one: every frame, and what happened
//! between them. For programs to read; the panel does not use it.

use std::{
    collections::VecDeque,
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

/// One frame. Times are in milliseconds.
#[derive(Default)]
pub struct Frame {
    pub output: String,
    pub cpu: f64,
    pub prepare: f64,
    /// Whole and blur, once the GPU has told.
    pub gpu: Option<(f64, f64)>,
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
    pub animating: bool,
    /// Who has changed something visible since the frame before, how often.
    pub updates: Vec<(String, u32)>,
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
                "gpu_ms": f.gpu.map(|g| round(g.0)),
                "blur_gpu_ms": f.gpu.map(|g| round(g.1)),
                "waited_ms": f.waited.map(round),
                "shown_ms": f.shown.map(|s| round(s.0)),
                "late": f.shown.map(|s| s.1),
                "fence_ms": f.fence.map(round),
                "told_ms": f.told.map(round),
                "vblank": f.vblank,
                "refresh_ms": round(f.refresh),
                "direct_scanout": f.planes.map(|p| p.0),
                "hardware_cursor": f.planes.map(|p| p.1),
                "animating": f.animating,
                "updates": f.updates.iter().cloned().collect::<std::collections::BTreeMap<_, _>>(),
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
        (frame.gpu, frame.awaits_gpu) = (Some((2.0, 0.5)), false);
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
