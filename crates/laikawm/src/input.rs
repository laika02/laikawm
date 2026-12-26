//! Input events, key bindings and their repetition.

use std::time::Duration;

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
        KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
    },
    input::{
        keyboard::{FilterResult, Keycode, Keysym, ModifiersState},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    reexports::calloop::timer::{TimeoutAction, Timer},
    utils::{Logical, Point, SERIAL_COUNTER},
};
use wm_config::{Action, Bind, Key, Mods};
use wm_core::{Command, WindowId};

use crate::state::State;

// Linux evdev button codes.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// What to do with a key press.
enum Press {
    Bind(Bind),
    CancelDrag,
    /// Consumed without effect.
    Nothing,
}

fn is_modifier(key: Keysym) -> bool {
    let raw = key.raw();
    (Keysym::Shift_L.raw()..=Keysym::Hyper_R.raw()).contains(&raw)
        || (Keysym::ISO_Lock.raw()..=Keysym::ISO_Level5_Lock.raw()).contains(&raw)
}

impl State {
    fn mods(&self, mods: &ModifiersState) -> Mods {
        let ModifiersState { ctrl, alt, shift, logo, .. } = *mods;
        Mods { primary: false, shift, ctrl, alt, logo }.normalized(self.settings.mod_key())
    }

    /// Whether `Mod` is held, alone among the non-Shift modifiers.
    fn only_mod_held(&self) -> bool {
        let mods = self.seat.get_keyboard().map(|k| k.modifier_state()).unwrap_or_default();
        self.mods(&mods) == Mods { primary: true, ..Mods::default() }
    }

    /// Looks up a key press. `key` is the unshifted symbol.
    fn press(&self, key: Keysym, mods: &ModifiersState) -> Option<Press> {
        if self.drag.is_some() && key == Keysym::Escape {
            return Some(Press::CancelDrag);
        }
        let mods = self.mods(mods);
        let sym = key.raw();
        let binds = self.settings.binds.get(&self.mode)?;
        if let Some(bind) = binds.get(&Key { mods, sym }) {
            return Some(Press::Bind(bind.clone()));
        }
        if self.mode.is_none() || is_modifier(key) {
            return None;
        }
        // Mod is often still held from entering the mode.
        let bind = binds.get(&Key { mods: Mods { primary: false, ..mods }, sym });
        Some(bind.map_or(Press::Nothing, |bind| Press::Bind(bind.clone())))
    }

    fn command(&mut self, command: Command) {
        if let Err(e) = self.apply(&command) {
            tracing::warn!("{command:?}: {e}");
        }
    }

    fn run(&mut self, action: Action) {
        match action {
            Action::Command(command) => self.command(command),
            Action::Exec(words) => self.spawn(&words[0], &words[1..]),
            Action::CloseWindow => {
                if let Some(id) = self.model.focused() {
                    self.close_window(id);
                }
            }
            Action::EnterMode(name) => self.set_mode(Some(name)),
            Action::ExitMode => self.set_mode(None),
            Action::ReloadConfig => {
                // Failures are logged and shown over IPC.
                let _ = self.reload_config();
            }
            Action::Quit => self.quit(),
        }
    }

    fn set_mode(&mut self, mode: Option<String>) {
        self.events_dirty |= self.mode != mode;
        self.mode = mode;
    }

    /// Runs a binding, and again while the key is held if it asks for that.
    fn trigger(&mut self, code: Keycode, bind: Bind) {
        for action in &bind.actions {
            self.run(action.clone());
        }
        // An action may have changed the configuration or the mode.
        if !bind.repeat {
            return;
        }
        let keyboard = &self.settings.current.keyboard;
        let interval = Duration::from_secs(1) / keyboard.repeat_rate as u32;
        let timer = Timer::from_duration(Duration::from_millis(keyboard.repeat_delay as u64));
        let token = self.loop_handle.insert_source(timer, move |_, _, state| {
            for action in &bind.actions {
                state.run(action.clone());
            }
            TimeoutAction::ToDuration(interval)
        });
        self.repeating = token.ok().map(|token| (code, token));
    }

    pub fn stop_repeat(&mut self) {
        if let Some((_, token)) = self.repeating.take() {
            self.loop_handle.remove(token);
        }
    }

    pub fn close_window(&self, id: wm_core::WindowId) -> bool {
        let toplevel = self.windows.get(&id).and_then(|m| m.window.toplevel());
        toplevel.map(|t| t.send_close()).is_some()
    }

    /// Releases every held key when the host takes focus away; otherwise
    /// clients and bindings would see e.g. Alt stuck down.
    pub fn host_focus_changed(&mut self, focused: bool) {
        if focused {
            return;
        }
        self.cancel_drag();
        self.stop_repeat();
        self.swallowed_keys.clear();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        for key in keyboard.pressed_keys() {
            let serial = SERIAL_COUNTER.next_serial();
            let time = smithay::backend::input::InputTime::now();
            keyboard.input::<(), _>(self, key, KeyState::Released, serial, time, |_, _, _| {
                FilterResult::Forward
            });
        }
    }

    pub fn process_input<I: InputBackend>(&mut self, event: InputEvent<I>) {
        match event {
            InputEvent::Keyboard { event } => self.on_key::<I>(event),
            InputEvent::PointerMotionAbsolute { event } => self.on_motion::<I>(event),
            InputEvent::PointerButton { event } => self.on_button::<I>(event),
            InputEvent::PointerAxis { event } => self.on_axis::<I>(event),
            _ => {}
        }
    }

    fn on_key<I: InputBackend>(&mut self, event: I::KeyboardKeyEvent) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        let (code, key_state) = (event.key_code(), event.state());
        // Another key takes over; only that key's own release ends it.
        if key_state == KeyState::Pressed || self.repeating.as_ref().is_some_and(|r| r.0 == code) {
            self.stop_repeat();
        }
        let serial = SERIAL_COUNTER.next_serial();
        let press =
            keyboard.input(self, code, key_state, serial, event.time(), |state, mods, handle| {
                if key_state == KeyState::Released {
                    return match state.swallowed_keys.iter().position(|k| *k == code) {
                        Some(i) => {
                            state.swallowed_keys.swap_remove(i);
                            FilterResult::Intercept(Press::Nothing)
                        }
                        None => FilterResult::Forward,
                    };
                }
                let key = handle.raw_latin_sym_or_raw_current_sym();
                match key.and_then(|key| state.press(key, mods)) {
                    Some(press) => {
                        state.swallowed_keys.push(code);
                        FilterResult::Intercept(press)
                    }
                    None => FilterResult::Forward,
                }
            });
        // Run outside the callback: actions take the keyboard lock again.
        match press {
            Some(Press::Bind(bind)) => self.trigger(code, bind),
            Some(Press::CancelDrag) => self.cancel_drag(),
            Some(Press::Nothing) | None => {}
        }
    }

    fn on_motion<I: InputBackend>(&mut self, event: I::PointerMotionAbsoluteEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // One unit per physical pixel of the window.
        let size = self.backend.window.window_size();
        let at = event.position_transformed((size.w, size.h).into());
        let Some(location) = self.window_to_global((at.x, at.y).into()) else {
            return;
        };
        let under = self.surface_under(location).filter(|_| self.drag.is_none());
        let serial = SERIAL_COUNTER.next_serial();
        pointer.motion(self, under, &MotionEvent { location, serial, time: event.time() });
        pointer.frame(self);
        self.update_drag(location);

        let hovered = self.window_at(location);
        let entered = hovered != self.hovered;
        self.hovered = hovered;
        if let Some(window_id) = hovered
            && entered
            && self.settings.current.focus_follows_mouse
            && self.drag.is_none()
            && !pointer.is_grabbed()
        {
            self.command(Command::Focus { window_id });
        }
        if hovered.is_none()
            && self.settings.current.focus_follows_mouse
            && self.drag.is_none()
            && !pointer.is_grabbed()
        {
            self.focus_output_at(location);
        }
    }

    /// The tab under the pointer in a window's strip.
    fn tab_at(&self, window: WindowId) -> Option<WindowId> {
        let at = self.seat.get_pointer()?.current_location();
        let mapped = self.windows.get(&window)?;
        mapped.tab_rects().find(|(_, r)| r.contains(at.x, at.y)).map(|(id, _)| id)
    }

    /// Focuses the output under the pointer, unless it has focus.
    fn focus_output_at(&mut self, at: Point<f64, Logical>) {
        let output = self.screen_at(at).map(|s| s.id);
        if let Some(output_id) = output.filter(|id| *id != self.model.focused_output()) {
            self.command(Command::FocusOutput { output_id });
        }
    }

    fn on_button<I: InputBackend>(&mut self, event: I::PointerButtonEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let (button, pressed) = (event.button_code(), event.state() == ButtonState::Pressed);
        if let Some(drag) = &self.drag {
            let ends = !pressed && button == drag.button;
            let forward = !pressed && (!ends || drag.client_initiated);
            if forward {
                // No client has pointer focus: this only settles the seat.
                self.send_button::<I>(&event);
            }
            if ends {
                self.finish_drag();
            }
            return;
        }
        if pressed && !pointer.is_grabbed() {
            let at = pointer.current_location();
            self.focus_layer_at(at);
            if self.window_at(at).is_none() {
                self.focus_output_at(at);
            }
        }
        if pressed
            && !pointer.is_grabbed()
            && let Some(window_id) = self.window_at(pointer.current_location())
        {
            self.command(Command::Focus { window_id: self.tab_at(window_id).unwrap_or(window_id) });
            if self.only_mod_held() && matches!(button, BTN_LEFT | BTN_RIGHT) {
                if button == BTN_LEFT {
                    self.start_move(window_id, button, false);
                } else {
                    self.start_resize(window_id, button, None);
                }
                if self.drag.is_some() {
                    return;
                }
            }
        }
        self.send_button::<I>(&event);
    }

    /// A click on a layer surface that accepts typing gives it the keyboard;
    /// any other click takes it back.
    fn focus_layer_at(&mut self, at: Point<f64, Logical>) {
        let hit = self.layer_under(true, at).or_else(|| {
            self.window_at(at).is_none().then(|| self.layer_under(false, at)).flatten()
        });
        let layer = hit.map(|(layer, ..)| layer).filter(|l| l.can_receive_keyboard_focus());
        if self.focused_layer != layer {
            self.focused_layer = layer;
            self.sync();
        }
    }

    fn send_button<I: InputBackend>(&mut self, event: &I::PointerButtonEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        pointer.button(
            self,
            &ButtonEvent {
                button: event.button_code(),
                state: event.state(),
                serial,
                time: event.time(),
            },
        );
        pointer.frame(self);
    }

    fn on_axis<I: InputBackend>(&mut self, event: I::PointerAxisEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let mut frame = AxisFrame::new(event.time()).source(event.source());
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let steps = event.amount_v120(axis);
            // One wheel notch (120 units) scrolls 15 logical pixels.
            let amount = event.amount(axis).or(steps.map(|s| s * 15.0 / 120.0)).unwrap_or(0.0);
            if amount != 0.0 {
                frame = frame.value(axis, amount);
                if let Some(steps) = steps {
                    frame = frame.v120(axis, steps as i32);
                }
            } else if event.source() == AxisSource::Finger && event.amount(axis) == Some(0.0) {
                frame = frame.stop(axis);
            }
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}
