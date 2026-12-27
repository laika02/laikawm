//! Input events, key bindings and their repetition.

use std::time::Duration;

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent,
        GestureEndEvent, GesturePinchUpdateEvent as _, GestureSwipeUpdateEvent as _, InputBackend,
        InputEvent, InputTime, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        PointerMotionEvent, Switch, SwitchState, SwitchToggleEvent,
    },
    input::{
        keyboard::{FilterResult, Keycode, Keysym, ModifiersState},
        pointer::{
            AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent,
            GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
            GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, MotionEvent,
            RelativeMotionEvent,
        },
    },
    reexports::{
        calloop::{
            RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::{
        keyboard_shortcuts_inhibit::{KeyboardShortcutsInhibitor, KeyboardShortcutsInhibitorSeat},
        pointer_constraints::{PointerConstraint, with_pointer_constraint},
    },
};
use wm_config::{Action, Bind, Key, Mods, Trigger};
use wm_core::{Command, WindowId};

use crate::state::State;

// Linux evdev button codes.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// What to do with a key press.
enum Press {
    Bind(Bind),
    CancelDrag,
    /// Whether to quit, as asked.
    Answer(bool),
    /// Goes to another virtual terminal.
    Terminal(i32),
    /// Consumed without effect.
    Nothing,
}

fn is_modifier(key: Keysym) -> bool {
    let raw = key.raw();
    (Keysym::Shift_L.raw()..=Keysym::Hyper_R.raw()).contains(&raw)
        || (Keysym::ISO_Lock.raw()..=Keysym::ISO_Level5_Lock.raw()).contains(&raw)
}

/// How long a resizing key is held before it repeats, at most.
const RESIZE_DELAY: Duration = Duration::from_millis(200);

/// Bindings that run again and again while their keys are held.
pub struct Repeating {
    token: RegistrationToken,
    held: Vec<(Keycode, Bind)>,
}

/// The commands of a binding that does nothing but resize.
fn resizes(bind: &Bind) -> Option<Vec<Command>> {
    let resize = |action: &Action| match action {
        Action::Command(command @ Command::Resize { .. }) => Some(command.clone()),
        _ => None,
    };
    bind.actions.iter().map(resize).collect()
}

/// How far the fingers themselves have gone sideways. What Smithay passes on is
/// accelerated, for pointers: with that, workspaces would go further for quick
/// fingers than for slow ones, and not come back to where they were.
fn unaccelerated_dx<I: InputBackend + 'static>(event: &I::GestureSwipeUpdateEvent) -> Option<f64> {
    use smithay::reexports::input::event::gesture::{
        GestureEventCoordinates, GestureSwipeUpdateEvent,
    };
    let event = (event as &dyn std::any::Any).downcast_ref::<GestureSwipeUpdateEvent>()?;
    Some(event.dx_unaccelerated())
}

impl State {
    fn mods(&self, mods: &ModifiersState) -> Mods {
        let ModifiersState { ctrl, alt, shift, logo, .. } = *mods;
        Mods { primary: false, shift, ctrl, alt, logo }.normalized(self.settings.mod_key())
    }

    /// What the focused window holds to get our shortcuts, such as a virtual machine.
    fn shortcuts_inhibitor(&self) -> Option<KeyboardShortcutsInhibitor> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.seat.keyboard_shortcuts_inhibitor_for_surface(&focus)
    }

    fn toggle_shortcuts_inhibit(&mut self) {
        match self.shortcuts_inhibitor() {
            Some(inhibitor) if inhibitor.is_active() => inhibitor.inactivate(),
            Some(inhibitor) => inhibitor.activate(),
            None => {}
        }
    }

    /// Whether `Mod` is held, alone among the non-Shift modifiers.
    fn only_mod_held(&self) -> bool {
        let mods = self.seat.get_keyboard().map(|k| k.modifier_state()).unwrap_or_default();
        self.mods(&mods) == Mods { primary: true, ..Mods::default() }
    }

    /// Looks up a key press. `key` is the unshifted symbol, and `inhibited` says that
    /// the focused window gets the shortcuts.
    fn press(&self, key: Keysym, mods: &ModifiersState, inhibited: bool) -> Option<Press> {
        if self.lock.is_active() {
            let key = Key { mods: self.mods(mods), sym: key.raw() };
            let bind = self.settings.binds.get(&None)?.get(&key)?;
            return bind.when_locked.then(|| Press::Bind(bind.clone()));
        }
        if self.prompt.is_some() {
            let yes = matches!(key, Keysym::Return | Keysym::KP_Enter);
            return Some(if is_modifier(key) { Press::Nothing } else { Press::Answer(yes) });
        }
        if self.drag.is_some() && key == Keysym::Escape {
            return Some(Press::CancelDrag);
        }
        let mods = self.mods(mods);
        let sym = key.raw();
        let binds = self.settings.binds.get(&self.mode)?;
        let bind = binds.get(&Key { mods, sym });
        if inhibited && self.mode.is_none() {
            // There must be a way out.
            let out = |bind: &&Bind| bind.actions.contains(&Action::ToggleShortcutsInhibit);
            return bind.filter(out).map(|bind| Press::Bind(bind.clone()));
        }
        if let Some(bind) = bind {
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

    pub fn run(&mut self, action: Action) {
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
            Action::PowerOutputs(on) => self.power_outputs(on),
            Action::NightLight(mode) => self.set_night_light(mode, None),
            Action::Profiler(switch) => self.switch_profiler(switch),
            Action::ToggleShortcutsInhibit => self.toggle_shortcuts_inhibit(),
            // The log and the state say so if it does not work.
            Action::ScreenShader(switch) => drop(self.switch_shader(switch)),
            Action::Quit { confirm: false } => self.quit(),
            Action::Quit { confirm: true } => self.ask_to_quit(),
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
        if let Some(repeating) = &mut self.repeating {
            // Only happens if `joins` said so.
            repeating.held.push((code, bind));
            return;
        }
        let keyboard = &self.settings.current.keyboard;
        let interval = Duration::from_secs(1) / keyboard.repeat_rate as u32;
        let mut delay = Duration::from_millis(keyboard.repeat_delay as u64);
        if resizes(&bind).is_some() {
            // Nobody types here, and waiting makes it feel slow.
            delay = delay.min(RESIZE_DELAY);
        }
        let token = self.loop_handle.insert_source(Timer::from_duration(delay), move |_, _, s| {
            s.repeat();
            TimeoutAction::ToDuration(interval)
        });
        self.repeating = token.ok().map(|token| Repeating { token, held: vec![(code, bind)] });
    }

    fn repeat(&mut self) {
        let Some(repeating) = &self.repeating else { return };
        let binds: Vec<Bind> = repeating.held.iter().map(|(_, bind)| bind.clone()).collect();
        // Two directions at once are one change: diagonal, not a staircase.
        let together: Option<Vec<_>> = binds.iter().map(resizes).collect();
        if let Some(commands) = together.map(|all| all.concat()) {
            if let Err((_, e)) = self.apply_together(&commands) {
                tracing::warn!("resizing: {e}");
            }
            return;
        }
        for action in binds.into_iter().flat_map(|bind| bind.actions) {
            self.run(action);
        }
    }

    /// Whether a key does its part along with those held already, rather
    /// than taking over from them.
    fn joins(&self, press: Option<&Press>) -> bool {
        let Some(Press::Bind(new)) = press else { return false };
        let resizing = |bind: &Bind| bind.repeat && resizes(bind).is_some();
        let held = self.repeating.as_ref().map(|r| &r.held);
        resizing(new) && held.is_some_and(|held| held.iter().all(|(_, bind)| resizing(bind)))
    }

    pub fn stop_repeat(&mut self) {
        if let Some(Repeating { token, .. }) = self.repeating.take() {
            self.loop_handle.remove(token);
        }
    }

    pub fn close_window(&self, id: wm_core::WindowId) -> bool {
        let toplevel = self.windows.get(&id).and_then(|m| m.window.toplevel());
        toplevel.map(|t| t.send_close()).is_some()
    }

    /// Releases every held key when the keyboard is taken from us, by the
    /// host or another virtual terminal; otherwise clients and bindings
    /// would see e.g. Alt stuck down.
    pub fn release_input(&mut self) {
        self.swipe_end(true);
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

    pub fn process_input<I: InputBackend + 'static>(&mut self, event: InputEvent<I>) {
        if !matches!(event, InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }) {
            self.activity();
        }
        match event {
            InputEvent::Keyboard { event } => self.on_key::<I>(event),
            InputEvent::PointerMotion { event } => self.on_relative_motion::<I>(event),
            InputEvent::SwitchToggle { event } => self.on_switch::<I>(event),
            InputEvent::GestureSwipeBegin { event } => {
                let (fingers, time) = (event.fingers(), event.time());
                let bound = |t: &Trigger| matches!(t, Trigger::Swipe(n, _) if *n == fingers);
                if self.settings.current.triggers.keys().any(bound) && !self.lock.is_active() {
                    self.swipe_begin(fingers);
                } else if let Some(pointer) = self.seat.get_pointer() {
                    let serial = SERIAL_COUNTER.next_serial();
                    let event = GestureSwipeBeginEvent { serial, time, fingers };
                    pointer.gesture_swipe_begin(self, &event);
                }
            }
            InputEvent::GestureSwipeUpdate { event } => {
                let (delta, time) = (event.delta(), event.time());
                if self.swipe.is_some() {
                    let sideways = unaccelerated_dx::<I>(&event).unwrap_or(delta.x);
                    let time = Duration::from_micros(time.micros());
                    self.swipe_update((sideways, delta.y).into(), time);
                } else if let Some(pointer) = self.seat.get_pointer() {
                    pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta });
                }
            }
            InputEvent::GestureSwipeEnd { event } => {
                let (cancelled, time) = (event.cancelled(), event.time());
                if self.swipe.is_some() {
                    if cancelled {
                        self.swipe_given_up();
                    } else {
                        self.swipe_end(false);
                    }
                } else if let Some(pointer) = self.seat.get_pointer() {
                    let serial = SERIAL_COUNTER.next_serial();
                    let event = GestureSwipeEndEvent { serial, time, cancelled };
                    pointer.gesture_swipe_end(self, &event);
                }
            }
            InputEvent::GesturePinchBegin { event } => {
                let Some(pointer) = self.seat.get_pointer() else { return };
                let serial = SERIAL_COUNTER.next_serial();
                let (time, fingers) = (event.time(), event.fingers());
                let event = GesturePinchBeginEvent { serial, time, fingers };
                pointer.gesture_pinch_begin(self, &event);
            }
            InputEvent::GesturePinchUpdate { event } => {
                let Some(pointer) = self.seat.get_pointer() else { return };
                let event = GesturePinchUpdateEvent {
                    time: event.time(),
                    delta: event.delta(),
                    scale: event.scale(),
                    rotation: event.rotation(),
                };
                pointer.gesture_pinch_update(self, &event);
            }
            InputEvent::GesturePinchEnd { event } => {
                let Some(pointer) = self.seat.get_pointer() else { return };
                let serial = SERIAL_COUNTER.next_serial();
                let (time, cancelled) = (event.time(), event.cancelled());
                let event = GesturePinchEndEvent { serial, time, cancelled };
                pointer.gesture_pinch_end(self, &event);
            }
            InputEvent::GestureHoldBegin { event } => {
                let Some(pointer) = self.seat.get_pointer() else { return };
                let serial = SERIAL_COUNTER.next_serial();
                let (time, fingers) = (event.time(), event.fingers());
                let event = GestureHoldBeginEvent { serial, time, fingers };
                pointer.gesture_hold_begin(self, &event);
            }
            InputEvent::GestureHoldEnd { event } => {
                let Some(pointer) = self.seat.get_pointer() else { return };
                let serial = SERIAL_COUNTER.next_serial();
                let (time, cancelled) = (event.time(), event.cancelled());
                let event = GestureHoldEndEvent { serial, time, cancelled };
                pointer.gesture_hold_end(self, &event);
            }
            InputEvent::PointerMotionAbsolute { event } => self.on_motion::<I>(event),
            InputEvent::PointerButton { event } => self.on_button::<I>(event),
            InputEvent::PointerAxis { event } => self.on_axis::<I>(event),
            _ => {}
        }
    }

    fn on_switch<I: InputBackend>(&mut self, event: I::SwitchToggleEvent) {
        if event.switch() == Some(Switch::Lid) {
            self.fire(match event.state() {
                SwitchState::On => Trigger::LidClose,
                SwitchState::Off => Trigger::LidOpen,
            });
        }
    }

    pub fn fire(&mut self, trigger: Trigger) {
        let bind = self.settings.current.triggers.get(&trigger).cloned();
        if let Some(bind) = bind.filter(|b| b.when_locked || !self.lock.is_active()) {
            bind.actions.into_iter().for_each(|action| self.run(action));
        }
    }

    fn on_key<I: InputBackend + 'static>(&mut self, event: I::KeyboardKeyEvent) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        // A virtual keyboard has only borrowed the keymap.
        let is_virtual = std::any::TypeId::of::<I>()
            == std::any::TypeId::of::<smithay::wayland::virtual_keyboard::VirtualKeyboardBackend>();
        if !is_virtual && std::mem::take(&mut self.foreign_keymap) {
            let config = self.settings.current.keyboard.clone();
            if let Err(e) = keyboard.set_xkb_config(self, crate::config::xkb(&config)) {
                tracing::error!("restoring the keymap: {e:?}");
            }
        }
        let (code, key_state) = (event.key_code(), event.state());
        if let Some(repeating) = &mut self.repeating
            && key_state == KeyState::Released
        {
            repeating.held.retain(|(held, _)| *held != code);
            if repeating.held.is_empty() {
                self.stop_repeat();
            }
        }
        // Asked here, as the keyboard is locked in the callback.
        let inhibited = self.shortcuts_inhibitor().is_some_and(|i| i.is_active());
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
                // Before anything else, so that there is always a way out.
                let actual = handle.modified_sym().raw();
                let first = Keysym::XF86_Switch_VT_1.raw();
                if (first..first + 12).contains(&actual) && state.backend.is_native() {
                    state.swallowed_keys.push(code);
                    return FilterResult::Intercept(Press::Terminal((actual - first + 1) as i32));
                }
                let key = handle.raw_latin_sym_or_raw_current_sym();
                match key.and_then(|key| state.press(key, mods, inhibited)) {
                    Some(press) => {
                        state.swallowed_keys.push(code);
                        FilterResult::Intercept(press)
                    }
                    None => FilterResult::Forward,
                }
            });
        // Another key takes over; only that key's own release ends it.
        if key_state == KeyState::Pressed && !self.joins(press.as_ref()) {
            self.stop_repeat();
        }
        // Run outside the callback: actions take the keyboard lock again.
        match press {
            Some(Press::Bind(bind)) => self.trigger(code, bind),
            Some(Press::CancelDrag) => self.cancel_drag(),
            Some(Press::Answer(true)) => self.quit(),
            Some(Press::Answer(false)) => self.dismiss_prompt(),
            Some(Press::Terminal(number)) => {
                self.neutral_gamma();
                if let Some(native) = self.backend.native() {
                    native.change_vt(number);
                }
            }
            Some(Press::Nothing) | None => {}
        }
    }

    fn on_motion<I: InputBackend>(&mut self, event: I::PointerMotionAbsoluteEvent) {
        let location = match self.backend.nested().map(|n| n.window.window_size()) {
            // One unit per physical pixel of the window.
            Some(size) => {
                let at = event.position_transformed((size.w, size.h).into());
                self.window_to_global((at.x, at.y).into())
            }
            // A tablet used as a pointer covers the focused screen.
            None => self.screens_by_focus().next().map(|screen| {
                let r = screen.rect();
                event.position_transformed((r.w, r.h).into())
                    + Point::from((r.x as f64, r.y as f64))
            }),
        };
        if let Some(location) = location {
            self.move_pointer(location, event.time());
        }
    }

    /// The closest place to `at` that is on a screen, coming from `from`.
    fn keep_on_screen(
        &self,
        from: Point<f64, Logical>,
        at: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        if self.screen_at(at).is_some() {
            return at;
        }
        // Slide along the edge of the screen it comes from.
        let Some(screen) = self.screen_at(from).or(self.screens.first()) else { return from };
        let r = screen.rect();
        // The far edge itself already belongs to the next screen.
        let within =
            |v: f64, start: i32, length: i32| v.clamp(start as f64, (start + length) as f64 - 0.01);
        (within(at.x, r.x, r.w), within(at.y, r.y, r.h)).into()
    }

    fn on_relative_motion<I: InputBackend>(&mut self, event: I::PointerMotionEvent) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        let from = pointer.current_location();
        let mut to = self.keep_on_screen(from, from + event.delta());
        let under = self.pointer_target(from);
        let motion = RelativeMotionEvent {
            delta: event.delta(),
            delta_unaccel: event.delta_unaccel(),
            time: event.time(),
        };
        pointer.relative_motion(self, under.clone(), &motion);

        // Games lock the pointer in place, or confine it to their window.
        if let Some((surface, origin)) = under {
            let mut locked = false;
            let mut region = None;
            with_pointer_constraint(&surface, &pointer, |constraint| {
                let Some(constraint) = constraint.filter(|c| c.is_active()) else { return };
                let area = constraint.region().cloned();
                let inside = |p: Point<f64, Logical>| {
                    area.as_ref().is_none_or(|a| a.contains((p - origin).to_i32_round()))
                };
                if !inside(from) {
                    return;
                }
                match &*constraint {
                    PointerConstraint::Locked(_) => locked = true,
                    PointerConstraint::Confined(_) => region = Some(area.clone()),
                }
            });
            if locked {
                pointer.frame(self);
                return;
            }
            if let Some(area) = region {
                let allowed = |p: Point<f64, Logical>| {
                    self.surface_under(p).is_some_and(|(s, _)| s == surface)
                        && area.as_ref().is_none_or(|a| a.contains((p - origin).to_i32_round()))
                };
                // Along an edge, one of the two directions is still free.
                let options = [to, (to.x, from.y).into(), (from.x, to.y).into()];
                to = options.into_iter().find(|p| allowed(*p)).unwrap_or(from);
            }
        }
        self.move_pointer(to, event.time());
    }

    /// The surface to tell about the pointer being at a point: none during a
    /// drag, which spares looking for it.
    fn pointer_target(&self, at: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.drag.is_some() { None } else { self.surface_under(at) }
    }

    /// Starts a lock or confinement the surface under the pointer asked for.
    pub fn activate_constraint(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        // Hardly any surface ever asks. Find out before the costly search.
        let asks = pointer.current_focus().is_some_and(|surface| {
            with_pointer_constraint(&surface, &pointer, |c| c.is_some_and(|c| !c.is_active()))
        });
        if !asks {
            return;
        }
        let at = pointer.current_location();
        let Some((surface, origin)) = self.surface_under(at) else { return };
        if pointer.current_focus().as_ref() != Some(&surface) {
            return;
        }
        with_pointer_constraint(&surface, &pointer, |constraint| {
            let Some(constraint) = constraint.filter(|c| !c.is_active()) else { return };
            let local = (at - origin).to_i32_round();
            if constraint.region().is_none_or(|region| region.contains(local)) {
                constraint.activate();
            }
        });
    }

    fn move_pointer(&mut self, location: Point<f64, Logical>, time: InputTime) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let under = self.pointer_target(location);
        let serial = SERIAL_COUNTER.next_serial();
        pointer.motion(self, under, &MotionEvent { location, serial, time });
        pointer.frame(self);
        self.update_drag(location);
        self.activate_constraint();
        if self.draws_cursor() || self.dnd_icon.is_some() {
            self.queue_redraw();
        }
        if self.lock.is_active() {
            return;
        }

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
        if pressed {
            self.dismiss_prompt();
        }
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
        if pressed && !pointer.is_grabbed() && !self.lock.is_active() {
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
            let inhibited = self.shortcuts_inhibitor().is_some_and(|i| i.is_active());
            if !inhibited && self.only_mod_held() && matches!(button, BTN_LEFT | BTN_RIGHT) {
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
