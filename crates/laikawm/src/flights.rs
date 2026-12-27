//! The frames on their way to one display.
//!
//! Usually that is one, and the next is begun once it is on the screen, to show
//! what is newest. If the GPU needs longer than a refresh for a frame, that
//! leaves it idle until the refresh after: fewer frames than it could draw, and
//! it lowers its clock for having so little to do. With `draw-ahead`, the next
//! frame is then drawn while the last is still being finished, until the GPU
//! has caught up.

use std::time::{Duration, Instant};

use smithay::backend::renderer::sync::SyncPoint;

pub struct Flight {
    pub began: Instant,
    /// Since when nothing but its own drawing keeps it from the screen.
    pub queued: Instant,
    /// Reached when the GPU has drawn it.
    pub drawn: SyncPoint,
    /// It shows the lock screen and nothing else.
    pub locked: bool,
}

#[derive(Default)]
pub struct Flights {
    next: Option<Flight>,
    /// Drawn ahead, to be shown after that.
    ahead: Option<Flight>,
    /// The GPU has not caught up yet.
    behind: bool,
}

impl Flights {
    pub fn any(&self) -> bool {
        self.next.is_some()
    }

    /// Whether another frame may be begun, `ahead` of one under way or not.
    pub fn may_draw(&self, ahead: bool, refresh: Duration, now: Instant) -> bool {
        let Some(next) = &self.next else {
            return true;
        };
        // One that was only begun late gains nothing: a frame begun once it is
        // on the screen would be shown as early, with newer contents.
        let slow = self.behind || now.saturating_duration_since(next.began) >= refresh;
        ahead && self.ahead.is_none() && slow && !next.drawn.is_reached()
    }

    pub fn add(&mut self, flight: Flight) {
        match self.next {
            None => self.next = Some(flight),
            Some(_) => self.ahead = Some(flight),
        }
    }

    /// The first of them is on the screen.
    pub fn landed(&mut self, now: Instant) -> Option<Flight> {
        let landed = self.next.take();
        self.next = self.ahead.take().map(|flight| Flight { queued: now, ..flight });
        self.behind = self.next.as_ref().is_some_and(|f| !f.drawn.is_reached());
        landed
    }

    /// None of them will be reported as shown.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        os::fd::OwnedFd,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering::Relaxed},
        },
    };

    use smithay::backend::renderer::sync::{Fence, Interrupted};

    use super::*;

    #[derive(Clone, Debug, Default)]
    struct Gpu(Arc<AtomicBool>);

    impl Fence for Gpu {
        fn is_signaled(&self) -> bool {
            self.0.load(Relaxed)
        }
        fn wait(&self) -> Result<(), Interrupted> {
            Ok(())
        }
        fn is_exportable(&self) -> bool {
            false
        }
        fn export(&self) -> Option<OwnedFd> {
            None
        }
    }

    const REFRESH: Duration = Duration::from_millis(7);

    fn flight(began: Instant) -> (Gpu, Flight) {
        let gpu = Gpu::default();
        let drawn = SyncPoint::from(gpu.clone());
        (gpu, Flight { began, queued: began, drawn, locked: false })
    }

    #[test]
    fn only_a_gpu_slower_than_the_display_is_drawn_ahead_for() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut flights = Flights::default();
        assert!(flights.may_draw(false, REFRESH, start) && !flights.any());
        let (first, f) = flight(start);
        flights.add(f);
        assert!(!flights.may_draw(true, REFRESH, at(6)), "it may still be in time");
        assert!(!flights.may_draw(false, REFRESH, at(8)), "not asked for");
        assert!(flights.may_draw(true, REFRESH, at(7)));
        first.0.store(true, Relaxed);
        assert!(!flights.may_draw(true, REFRESH, at(8)), "it only missed the refresh");
        first.0.store(false, Relaxed);

        let (second, f) = flight(at(8));
        flights.add(f);
        assert!(!flights.may_draw(true, REFRESH, at(30)), "never two ahead");
        assert_eq!(flights.landed(at(14)).unwrap().began, start);
        // Behind as long as what is next is not drawn by the time it is next.
        assert!(flights.may_draw(true, REFRESH, at(14)));
        let (third, f) = flight(at(14));
        flights.add(f);
        second.0.store(true, Relaxed);
        third.0.store(true, Relaxed);
        let landed = flights.landed(at(21)).unwrap();
        assert_eq!((landed.began, landed.queued), (at(8), at(14)));
        assert!(!flights.may_draw(true, REFRESH, at(21)), "caught up");
        assert_eq!(flights.landed(at(28)).unwrap().began, at(14));
        assert!(!flights.any() && flights.landed(at(35)).is_none());

        let (_, f) = flight(at(40));
        flights.add(f);
        assert!(!flights.may_draw(true, REFRESH, at(41)), "starts anew");
        flights.clear();
        assert!(flights.may_draw(true, REFRESH, at(41)) && !flights.any());
    }
}
