//! ext-session-lock: a security boundary. While it is up, outputs show the
//! lock program's surfaces or a plain color, and nothing else gets input.
//!
//! If the lock program dies, the session stays locked. Another one may take
//! its place: from a different virtual terminal, run a lock program with
//! this session's WAYLAND_DISPLAY.

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
        wayland_server::{
            Resource,
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        },
    },
    utils::SERIAL_COUNTER,
    wayland::session_lock::{
        LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
    },
};
use wm_core::OutputId;

use crate::{outputs::Screen, state::State};

pub enum Lock {
    Open,
    /// Everything is hidden already, but not yet on every screen.
    Closing(SessionLocker),
    Closed(ExtSessionLockV1),
}

impl Lock {
    /// Whether the session's content must be hidden.
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Open)
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, locker: SessionLocker) {
        match &self.lock {
            Lock::Open => {}
            // The previous lock program died: let this one take over.
            Lock::Closed(old) if !old.is_alive() => {
                let new = locker.ext_session_lock().clone();
                self.forget_lock_surfaces();
                self.lock = Lock::Closed(new);
                locker.lock();
                self.sync();
                return;
            }
            // Dropping the locker tells the client it was refused.
            _ => return,
        }
        tracing::info!("locking the session");
        self.cancel_drag();
        self.cancel_follow();
        self.stop_repeat();
        self.forget_lock_surfaces();
        self.lock = Lock::Closing(locker);
        // Menus and drag and drop hold on to input otherwise.
        let time = smithay::backend::input::InputTime::now();
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.unset_grab(self);
        }
        self.focused_layer = None;
        self.sync();
    }

    fn unlock(&mut self) {
        tracing::info!("session unlocked");
        let was_locked = matches!(self.lock, Lock::Closed(_));
        self.lock = Lock::Open;
        self.forget_lock_surfaces();
        self.sync();
        if was_locked {
            self.run_hooks("unlocked", serde_json::json!({}));
        }
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let ours = match &self.lock {
            Lock::Open => false,
            Lock::Closing(locker) => locker.ext_session_lock() == surface.ext_session_lock(),
            Lock::Closed(lock) => lock == surface.ext_session_lock(),
        };
        let output = Output::from_resource(&output);
        let screen = self.screens.iter_mut().find(|s| Some(&s.output) == output.as_ref());
        let Some(screen) = screen.filter(|_| ours) else {
            return;
        };
        screen.lock_surface = Some(surface);
        screen.configure_lock_surface();
        self.sync();
    }

    fn lock_destroyed(&mut self, lock: &ExtSessionLockV1) {
        if matches!(&self.lock, Lock::Closing(locker) if locker.ext_session_lock() == lock) {
            self.unlock();
        }
    }
}

impl Screen {
    pub fn configure_lock_surface(&self) {
        if let Some(surface) = &self.lock_surface {
            let r = self.rect();
            surface.with_pending_state(|s| s.size = Some((r.w as u32, r.h as u32).into()));
            surface.send_configure();
        }
    }

    /// The lock program's surface here, while it is alive.
    pub fn live_lock_surface(&self) -> Option<&WlSurface> {
        self.lock_surface.as_ref().filter(|s| s.alive()).map(|s| s.wl_surface())
    }
}

impl State {
    fn forget_lock_surfaces(&mut self) {
        for screen in &mut self.screens {
            screen.lock_surface = None;
            screen.shows_lock = false;
        }
    }

    /// A frame without session content has reached this screen.
    pub fn lock_shown(&mut self, id: OutputId) {
        if let Some(screen) = self.screens.iter_mut().find(|s| s.id == id) {
            screen.shows_lock = true;
        }
    }

    /// Tells the lock program once no screen shows the session any more.
    pub fn confirm_lock(&mut self) {
        if !matches!(self.lock, Lock::Closing(_)) {
            return;
        }
        // Screens that are off show nothing now, and the lock when they wake.
        if self.backend.is_showing() && !self.screens.iter().all(|s| s.shows_lock) {
            return;
        }
        if let Lock::Closing(locker) = std::mem::replace(&mut self.lock, Lock::Open) {
            self.lock = Lock::Closed(locker.ext_session_lock().clone());
            locker.lock();
            self.events_dirty = true;
            tracing::info!("session locked");
            self.run_hooks("locked", serde_json::json!({}));
        }
    }

    /// Who gets the keyboard while locked: the surface on the focused screen,
    /// or any other.
    pub fn lock_keyboard_target(&self) -> Option<WlSurface> {
        self.screens_by_focus().find_map(|s| s.live_lock_surface()).cloned()
    }
}
