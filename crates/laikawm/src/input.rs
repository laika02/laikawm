//! Input events and the built-in key bindings. Bindings move to KDL in M3.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
        KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
    },
    input::{
        keyboard::{FilterResult, Keysym, ModifiersState},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    utils::{SERIAL_COUNTER, Size},
};
use wm_core::{Axis as SplitAxis, Command, Direction, WorkspaceId};

use crate::state::State;

const RESIZE_STEP: i32 = 20;
// Linux evdev button codes.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModKey {
    Alt,
    Super,
}

impl ModKey {
    /// Held, and not together with the other candidate.
    fn is_held(self, mods: &ModifiersState) -> bool {
        match self {
            ModKey::Alt => mods.alt && !mods.logo,
            ModKey::Super => mods.logo && !mods.alt,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMode {
    Normal,
    Resize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Command(Command),
    Terminal,
    CloseWindow,
    Mode(KeyMode),
    CancelDrag,
    Quit,
    /// Consumed without effect (unbound key in a modal mode).
    Nothing,
}

fn direction(key: Keysym) -> Option<Direction> {
    Some(match key {
        Keysym::h | Keysym::Left => Direction::Left,
        Keysym::j | Keysym::Down => Direction::Down,
        Keysym::k | Keysym::Up => Direction::Up,
        Keysym::l | Keysym::Right => Direction::Right,
        _ => return None,
    })
}

fn is_modifier(key: Keysym) -> bool {
    (Keysym::Shift_L.raw()..=Keysym::Hyper_R.raw()).contains(&key.raw())
}

/// Looks up a key press. `key` is the unshifted symbol.
fn binding(key: Keysym, mods: &ModifiersState, mod_key: ModKey, mode: KeyMode) -> Option<Action> {
    if mode == KeyMode::Resize && !is_modifier(key) {
        return Some(match (key, direction(key)) {
            (_, Some(direction)) => {
                Action::Command(Command::Resize { direction, amount: RESIZE_STEP })
            }
            (Keysym::Escape | Keysym::Return, _) => Action::Mode(KeyMode::Normal),
            _ => Action::Nothing,
        });
    }
    if !mod_key.is_held(mods) {
        return None;
    }
    if let Some(direction) = direction(key) {
        return match (mods.shift, mods.ctrl) {
            (false, false) => Some(Action::Command(Command::FocusDirection { direction })),
            (true, false) => Some(Action::Command(Command::Move { direction })),
            (false, true) => Some(Action::Command(Command::Swap { direction })),
            (true, true) => None,
        };
    }
    if mods.ctrl {
        return None;
    }
    let digit = key.raw().wrapping_sub(Keysym::_0.raw());
    if digit <= 9 {
        let workspace = WorkspaceId(if digit == 0 { 10 } else { digit });
        return Some(Action::Command(if mods.shift {
            Command::MoveToWorkspace { workspace }
        } else {
            Command::SelectWorkspace { workspace }
        }));
    }
    Some(match (key, mods.shift) {
        (Keysym::Return, false) => Action::Terminal,
        (Keysym::q, false) => Action::CloseWindow,
        (Keysym::r, false) => Action::Mode(KeyMode::Resize),
        (Keysym::b, false) => {
            Action::Command(Command::SplitNext { axis: Some(SplitAxis::Horizontal) })
        }
        (Keysym::v, false) => {
            Action::Command(Command::SplitNext { axis: Some(SplitAxis::Vertical) })
        }
        (Keysym::s, false) => Action::Command(Command::ToggleSticky {}),
        (Keysym::minus, true) => Action::Command(Command::MoveToScratchpad {}),
        (Keysym::minus, false) => Action::Command(Command::ToggleScratchpad {}),
        (Keysym::space, true) => Action::Command(Command::ToggleFloating {}),
        (Keysym::space, false) => Action::Command(Command::FocusOtherLayer {}),
        (Keysym::m, false) => Action::Command(Command::ToggleMaximized {}),
        (Keysym::f, false) => Action::Command(Command::ToggleFullscreen {}),
        (Keysym::e, true) => Action::Quit,
        _ => return None,
    })
}

impl State {
    fn run(&mut self, action: Action) {
        match action {
            Action::Command(command) => {
                if let Err(e) = self.apply(&command) {
                    tracing::warn!("{command:?}: {e}");
                }
            }
            Action::Terminal => {
                let terminal = std::env::var("TERMINAL").unwrap_or_else(|_| "alacritty".into());
                self.spawn(&terminal, &[]);
            }
            Action::CloseWindow => {
                if let Some(id) = self.model.focused() {
                    self.close_window(id);
                }
            }
            Action::Mode(mode) => self.key_mode = mode,
            Action::CancelDrag => self.cancel_drag(),
            Action::Quit => self.quit(),
            Action::Nothing => {}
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
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let (code, key_state) = (event.key_code(), event.state());
        let serial = SERIAL_COUNTER.next_serial();
        let action =
            keyboard.input(self, code, key_state, serial, event.time(), |state, mods, handle| {
                if key_state == KeyState::Released {
                    return match state.swallowed_keys.iter().position(|k| *k == code) {
                        Some(i) => {
                            state.swallowed_keys.swap_remove(i);
                            FilterResult::Intercept(Action::Nothing)
                        }
                        None => FilterResult::Forward,
                    };
                }
                let key = handle.raw_latin_sym_or_raw_current_sym();
                let action = if state.drag.is_some() && key == Some(Keysym::Escape) {
                    Some(Action::CancelDrag)
                } else {
                    key.and_then(|key| binding(key, mods, state.mod_key, state.key_mode))
                };
                match action {
                    Some(action) => {
                        state.swallowed_keys.push(code);
                        FilterResult::Intercept(action)
                    }
                    None => FilterResult::Forward,
                }
            });
        // Run outside the callback: actions take the keyboard lock again.
        if let Some(action) = action {
            self.run(action);
        }
    }

    fn on_motion<I: InputBackend>(&mut self, event: I::PointerMotionAbsoluteEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(mode) = self.output.current_mode() else {
            return;
        };
        let scale = self.output.current_scale().fractional_scale();
        let size: Size<f64, _> = mode.size.to_f64().to_logical(scale);
        let location = event.position_transformed(size.to_i32_ceil());
        let under = self.surface_under(location).filter(|_| self.drag.is_none());
        let serial = SERIAL_COUNTER.next_serial();
        pointer.motion(self, under, &MotionEvent { location, serial, time: event.time() });
        pointer.frame(self);
        self.update_drag(location);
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
            self.focus_layer_at(pointer.current_location());
        }
        if pressed
            && !pointer.is_grabbed()
            && let Some(window_id) = self.window_at(pointer.current_location())
        {
            self.run(Action::Command(Command::Focus { window_id }));
            let mods = self.seat.get_keyboard().map(|k| k.modifier_state()).unwrap_or_default();
            if self.mod_key.is_held(&mods) && matches!(button, BTN_LEFT | BTN_RIGHT) {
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
    fn focus_layer_at(&mut self, at: smithay::utils::Point<f64, smithay::utils::Logical>) {
        let (above, below) = self.shown_layers();
        let hit = self.layer_under(above, at).or_else(|| {
            self.window_at(at).is_none().then(|| self.layer_under(below, at)).flatten()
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
