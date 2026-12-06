//! Canvas widgets: the fader with its meter, and the volume knob.

use std::time::{Duration, Instant};

use iced::widget::canvas::{self, Action, Event, Frame, Geometry, Path, Stroke, Text};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme, alignment};
use iced::{keyboard, mouse};

use super::model::{fader_db, fader_pos};
use crate::desk::OFF_DB;

pub const BG: Color = Color::from_rgb(0.086, 0.090, 0.102);
pub const PANEL: Color = Color::from_rgb(0.118, 0.122, 0.137);
pub const LINE: Color = Color::from_rgb(0.200, 0.204, 0.224);
pub const TEXT: Color = Color::from_rgb(0.902, 0.906, 0.918);
pub const DIM: Color = Color::from_rgb(0.560, 0.565, 0.588);
pub const TEAL: Color = Color::from_rgb(0.275, 0.745, 0.835);
pub const LILAC: Color = Color::from_rgb(0.690, 0.560, 0.945);
pub const GREEN: Color = Color::from_rgb(0.290, 0.780, 0.470);
pub const AMBER: Color = Color::from_rgb(0.910, 0.720, 0.280);
pub const RED: Color = Color::from_rgb(0.910, 0.330, 0.310);

/// Mix colours in bus order (spec §5.4): Main neutral, A teal, B lilac.
pub fn mix_color(k: usize) -> Color {
    [Color::from_rgb(0.75, 0.76, 0.78), TEAL, LILAC, AMBER, GREEN].get(k).copied().unwrap_or(DIM)
}

const TICKS: [(f32, &str); 8] =
    [(6.0, "+6"), (0.0, "0"), (-6.0, "-6"), (-12.0, "-12"), (-24.0, "-24"), (-48.0, "-48"), (OFF_DB, "-∞"), (-12.0, "")];

/// One meter channel: the level now and the held peak, dBFS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterBar {
    pub level: f32,
    pub peak: f32,
    pub clip: bool,
}

pub struct Fader<Message> {
    pub db: f32,
    /// Highest value the fader takes: +6 for sends, 0 for masters.
    pub max: f32,
    pub color: Color,
    pub active: bool,
    /// Meter channels beside the fader; none for a meter-less fader.
    pub meters: Vec<MeterBar>,
    /// No fader cap: a meter only (Main mix master).
    pub meter_only: bool,
    pub on_change: fn(f32) -> Message,
    /// A click on a clip light: clear it.
    pub on_clip: Option<Message>,
    /// False while a sheet covers the page: its fields take the keys.
    pub keys: bool,
}

#[derive(Default)]
pub struct FaderState {
    wheel: f32,
    dragging: Option<(f32, f32)>,
    focused: bool,
    mods: keyboard::Modifiers,
    last_press: Option<Instant>,
}

const TOP: f32 = 12.0;
const BOTTOM: f32 = 10.0;
const TRACK_X: f32 = 44.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(350);

fn y_of(pos: f32, h: f32) -> f32 {
    TOP + (1.0 - pos) * (h - TOP - BOTTOM)
}

/// One step of the wheel or an arrow key (spec §8.6): 1 dB, 0.1 dB with
/// Shift, 6 dB with Ctrl. Up from −∞ starts at −60 dB.
pub fn step_db(db: f32, up: bool, mods: keyboard::Modifiers, max: f32) -> f32 {
    let size = if mods.shift() {
        0.1
    } else if mods.control() {
        6.0
    } else {
        1.0
    };
    if db <= OFF_DB {
        return if up { (-60.0f32).min(max) } else { OFF_DB };
    }
    let v = ((db + if up { size } else { -size }) * 10.0).round() / 10.0;
    if v < -89.95 { OFF_DB } else { v.min(max) }
}

/// Pixels of touchpad scroll that make one wheel step.
const PIXELS_PER_STEP: f32 = 40.0;

/// One wheel event as at most one step. A notch is a step; a touchpad
/// sends many small pixel deltas, which `rest` collects into steps, so a
/// swipe does not run a level from bottom to top.
fn wheel_dir(delta: &mouse::ScrollDelta, rest: &mut f32) -> Option<bool> {
    // Shift turns the wheel horizontal on some systems.
    let pick = |x: f32, y: f32| if y != 0.0 { y } else { x };
    match delta {
        mouse::ScrollDelta::Lines { x, y } => {
            let v = pick(*x, *y);
            (v != 0.0).then_some(v > 0.0)
        }
        mouse::ScrollDelta::Pixels { x, y } => {
            *rest += pick(*x, *y);
            if rest.abs() < PIXELS_PER_STEP {
                return None;
            }
            let up = *rest > 0.0;
            *rest -= PIXELS_PER_STEP.copysign(*rest);
            Some(up)
        }
    }
}

impl<Message> Fader<Message> {
    fn meter_x(&self) -> f32 {
        if self.meter_only { TRACK_X - 2.0 } else { TRACK_X + 16.0 }
    }
}

impl<Message: Clone> canvas::Program<Message> for Fader<Message> {
    type State = FaderState;

    fn update(&self, state: &mut FaderState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Message>> {
        let travel = bounds.height - TOP - BOTTOM;
        let set = |db: f32| Some(Action::publish((self.on_change)(db.clamp(OFF_DB, self.max))).and_capture());
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                // Shift changes the scale: the drag goes on from where it is,
                // or releasing Shift would multiply the distance by ten.
                if let (Some((y0, p0)), Some(c)) = (state.dragging, cursor.land().position())
                    && m.shift() != state.mods.shift()
                {
                    let scale = if state.mods.shift() { 0.1 } else { 1.0 };
                    let p = (p0 - (c.y - bounds.y - y0) / travel * scale).clamp(0.0, 1.0);
                    state.dragging = Some((c.y - bounds.y, p));
                }
                state.mods = *m;
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(p) = cursor.position_in(bounds) else {
                    state.focused = false;
                    return None;
                };
                let mx = self.meter_x();
                if p.y < TOP && p.x >= mx && p.x < mx + 6.0 * self.meters.len() as f32 {
                    return self.on_clip.clone().map(|m| Action::publish(m).and_capture());
                }
                if self.meter_only {
                    return None;
                }
                state.focused = true;
                let now = Instant::now();
                let double = state.last_press.is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);
                state.last_press = Some(now);
                if state.mods.control() {
                    return set(OFF_DB);
                }
                if double {
                    state.dragging = None;
                    return set(0.0);
                }
                // A press anywhere starts a drag from the current value: a
                // stray click near the top must not jump to +6 dB.
                state.dragging = Some((p.y, fader_pos(self.db)));
                Some(Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // The press point came from the cursor, which a scrollable
                // translates; the event position is not translated.
                // With no cursor (it left the window) the move is skipped:
                // the event position would be off by the scroll.
                let y = cursor.land().position()?.y;
                let (y0, p0) = state.dragging?;
                // Shift moves ten times finer.
                let scale = if state.mods.shift() { 0.1 } else { 1.0 };
                let p = (p0 - (y - bounds.y - y0) / travel * scale).clamp(0.0, 1.0);
                set(fader_db(p))
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragging.take()?;
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if !self.meter_only => {
                cursor.position_in(bounds)?;
                let up = wheel_dir(delta, &mut state.wheel)?;
                set(step_db(self.db, up, state.mods, self.max))
            }
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(k), modifiers, .. }) if state.focused && self.keys => {
                let up = match k {
                    keyboard::key::Named::ArrowUp => true,
                    keyboard::key::Named::ArrowDown => false,
                    keyboard::key::Named::Escape => {
                        state.focused = false;
                        return Some(Action::request_redraw());
                    }
                    _ => return None,
                };
                set(step_db(self.db, up, *modifiers, self.max))
            }
            _ => None,
        }
    }

    fn draw(&self, state: &FaderState, renderer: &Renderer, _theme: &Theme, bounds: Rectangle, _cursor: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, bounds.size());
        let h = bounds.height;
        let track_x = TRACK_X;
        // Scale.
        for (db, label) in TICKS.iter().filter(|(_, l)| !l.is_empty()) {
            let y = y_of(fader_pos(*db), h);
            f.fill_text(Text {
                content: label.replace('-', "−"),
                position: Point::new(track_x - 12.0, y),
                color: DIM,
                size: 11.0.into(),
                align_x: alignment::Horizontal::Right.into(),
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
            f.fill_rectangle(Point::new(track_x - 9.0, y), Size::new(4.0, 1.0), DIM);
        }
        // Track and fill.
        let top = y_of(1.0, h);
        let bottom = y_of(0.0, h);
        f.fill_rectangle(Point::new(track_x - 1.5, top), Size::new(3.0, bottom - top), LINE);
        if !self.meter_only {
            let cap = y_of(fader_pos(self.db), h);
            let fill = if self.active { self.color } else { Color { a: 0.45, ..self.color } };
            f.fill_rectangle(Point::new(track_x - 1.5, cap), Size::new(3.0, bottom - cap), fill);
            let capr = Path::rounded_rectangle(Point::new(track_x - 9.0, cap - 9.0), Size::new(18.0, 18.0), 3.0.into());
            f.fill(&capr, Color::from_rgb(0.30, 0.31, 0.34));
            // A focused fader takes the arrow keys; its cap shows it.
            let edge = if state.focused { self.color } else { Color::from_rgb(0.42, 0.43, 0.46) };
            f.stroke(&capr, Stroke::default().with_color(edge).with_width(if state.focused { 1.5 } else { 1.0 }));
            f.fill_rectangle(Point::new(track_x - 6.0, cap - 1.0), Size::new(12.0, 2.0), fill);
        }
        // Meter channels, right next to the fader.
        let mx = self.meter_x();
        for (k, m) in self.meters.iter().enumerate() {
            let x = mx + k as f32 * 6.0;
            f.fill_rectangle(Point::new(x, top), Size::new(4.0, bottom - top), Color::from_rgb(0.15, 0.16, 0.17));
            let lv = y_of(fader_pos(m.level), h);
            if m.level > -66.0 {
                let c = if m.level > -0.5 {
                    RED
                } else if m.level > -9.0 {
                    AMBER
                } else {
                    GREEN
                };
                f.fill_rectangle(Point::new(x, lv), Size::new(4.0, bottom - lv), Color { a: 0.85, ..c });
            }
            if m.peak > -66.0 {
                f.fill_rectangle(Point::new(x, y_of(fader_pos(m.peak), h)), Size::new(4.0, 1.5), TEXT);
            }
            if m.clip {
                f.fill_rectangle(Point::new(x, 2.0), Size::new(4.0, 4.0), RED);
            }
        }
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &FaderState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if self.meter_only {
            mouse::Interaction::default()
        } else if state.dragging.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

/// A volume knob: drag up and down or scroll; −∞ to 0 dB.
pub struct Knob<Message> {
    pub db: f32,
    pub label: String,
    pub unit: String,
    pub big: bool,
    pub on_change: fn(f32) -> Message,
    /// A wheel notch: a step the daemon resolves from what it knows.
    pub on_step: fn(f32) -> Message,
}

#[derive(Default)]
pub struct KnobState {
    dragging: Option<(f32, f32)>,
    wheel: f32,
}

const KNOB_MIN: f32 = -60.0;

fn knob_frac(db: f32) -> f32 {
    if db <= KNOB_MIN { 0.0 } else { (db - KNOB_MIN) / -KNOB_MIN }
}

impl<Message: Clone> canvas::Program<Message> for Knob<Message> {
    type State = KnobState;

    fn update(&self, state: &mut KnobState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Message>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                state.dragging = Some((p.y, self.db.max(KNOB_MIN)));
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // The press point came from the cursor, which a scrollable
                // translates; the event position is not translated.
                // With no cursor (it left the window) the move is skipped:
                // the event position would be off by the scroll.
                let y = cursor.land().position()?.y;
                let (y0, d0) = state.dragging?;
                let db = (d0 - (y - bounds.y - y0) * 0.25).clamp(KNOB_MIN - 0.5, 0.0);
                let db = if db < KNOB_MIN { OFF_DB } else { (db * 2.0).round() / 2.0 };
                Some(Action::publish((self.on_change)(db)).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragging.take()?;
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                cursor.position_in(bounds)?;
                let up = wheel_dir(delta, &mut state.wheel)?;
                Some(Action::publish((self.on_step)(if up { 1.0 } else { -1.0 })).and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, _state: &KnobState, renderer: &Renderer, _theme: &Theme, bounds: Rectangle, _cursor: mouse::Cursor) -> Vec<Geometry> {
        use std::f32::consts::PI;
        let mut f = Frame::new(renderer, bounds.size());
        let c = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let r = bounds.width.min(bounds.height) / 2.0 - 6.0;
        let start = 0.75 * PI;
        let sweep = 1.5 * PI;
        let arc = |to: f32| {
            Path::new(|b| {
                b.arc(canvas::path::Arc {
                    center: c,
                    radius: r,
                    start_angle: iced::Radians(start),
                    end_angle: iced::Radians(start + sweep * to),
                });
            })
        };
        f.stroke(&arc(1.0), Stroke::default().with_color(LINE).with_width(5.0));
        let frac = knob_frac(self.db);
        if frac > 0.0 {
            f.stroke(&arc(frac), Stroke::default().with_color(TEXT).with_width(5.0));
        }
        let a = start + sweep * frac;
        f.fill(&Path::circle(Point::new(c.x + r * a.cos(), c.y + r * a.sin()), 4.0), TEXT);
        f.fill(&Path::circle(c, r - 10.0), PANEL);
        f.fill_text(Text {
            content: self.label.clone(),
            position: Point::new(c.x, c.y - 4.0),
            color: TEXT,
            size: (if self.big { 26.0 } else { 18.0 }).into(),
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
        f.fill_text(Text {
            content: self.unit.clone(),
            position: Point::new(c.x, c.y + if self.big { 18.0 } else { 13.0 }),
            color: DIM,
            size: 11.0.into(),
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &KnobState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.dragging.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

/// What a [`DragValue`] edits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    /// A level in dB, −∞ to `max`.
    Level { max: f32 },
    /// A pan, −1 (left) to 1 (right).
    Pan,
}

/// A number cell of the Matrix: drag up and down or scroll to change it,
/// double-click to type it.
pub struct DragValue<'a, Message> {
    pub value: f32,
    pub kind: Value,
    pub color: Color,
    /// Muted look: the send is closed or the input muted.
    pub faint: bool,
    pub on_change: Box<dyn Fn(f32) -> Message + 'a>,
    pub on_edit: Message,
}

#[derive(Default)]
pub struct DragState {
    wheel: f32,
    dragging: Option<(f32, f32)>,
    mods: keyboard::Modifiers,
    last_press: Option<Instant>,
}

impl<Message: Clone> DragValue<'_, Message> {
    fn moved(&self, start: f32, dy: f32, fine: bool) -> f32 {
        let k = if fine { 0.1 } else { 1.0 };
        match self.kind {
            // A pixel is a quarter dB, measured on the fader's travel so the
            // feel matches the strips.
            // Above the fader's +6 dB top (the second speakers' trim goes to
            // +12) the travel cannot reach it: a quarter dB a pixel instead.
            Value::Level { max } if max > crate::desk::SEND_MAX_DB => ((start - dy * k * 0.25).min(max) * 10.0).round() / 10.0,
            Value::Level { max } => {
                let p = (fader_pos(start) - dy * k / 300.0).clamp(0.0, 1.0);
                fader_db(p).min(max)
            }
            Value::Pan => ((start - dy * k / 100.0).clamp(-1.0, 1.0) * 100.0).round() / 100.0,
        }
    }

    fn text(&self) -> String {
        match self.kind {
            Value::Level { .. } => super::model::fmt_level(self.value),
            Value::Pan => crate::desk::ops::fmt_pan(self.value),
        }
    }
}

impl<Message: Clone> canvas::Program<Message> for DragValue<'_, Message> {
    type State = DragState;

    fn update(&self, state: &mut DragState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Message>> {
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                // As on the fader: Shift re-anchors the drag where it is.
                if let (Some((y0, v0)), Some(c)) = (state.dragging, cursor.land().position())
                    && m.shift() != state.mods.shift()
                {
                    let v = self.moved(v0, c.y - bounds.y - y0, state.mods.shift());
                    state.dragging = Some((c.y - bounds.y, v));
                }
                state.mods = *m;
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                let now = Instant::now();
                let double = state.last_press.is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);
                state.last_press = Some(now);
                if double {
                    state.dragging = None;
                    return Some(Action::publish(self.on_edit.clone()).and_capture());
                }
                if state.mods.control() {
                    let v = match self.kind {
                        Value::Level { .. } => OFF_DB,
                        Value::Pan => 0.0,
                    };
                    return Some(Action::publish((self.on_change)(v)).and_capture());
                }
                state.dragging = Some((p.y, self.value));
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // The press point came from the cursor, which a scrollable
                // translates; the event position is not translated.
                // With no cursor (it left the window) the move is skipped:
                // the event position would be off by the scroll.
                let y = cursor.land().position()?.y;
                let (y0, v0) = state.dragging?;
                let v = self.moved(v0, y - bounds.y - y0, state.mods.shift());
                Some(Action::publish((self.on_change)(v)).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.dragging.take()?;
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                cursor.position_in(bounds)?;
                let up = wheel_dir(delta, &mut state.wheel)?;
                let v = match self.kind {
                    Value::Level { max } => step_db(self.value, up, state.mods, max),
                    Value::Pan => {
                        let s = if state.mods.shift() { 0.01 } else { 0.05 };
                        ((self.value + if up { s } else { -s }).clamp(-1.0, 1.0) * 100.0).round() / 100.0
                    }
                };
                Some(Action::publish((self.on_change)(v)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, state: &DragState, renderer: &Renderer, _theme: &Theme, bounds: Rectangle, cursor: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, bounds.size());
        let hover = cursor.is_over(bounds) || state.dragging.is_some();
        f.fill(&Path::rounded_rectangle(Point::ORIGIN, bounds.size(), 3.0.into()), if hover { LINE } else { PANEL });
        // How far up the scale: a thin bar under the number.
        let frac = match self.kind {
            Value::Level { .. } => fader_pos(self.value),
            Value::Pan => (self.value + 1.0) / 2.0,
        };
        let c = if self.faint { Color { a: 0.35, ..self.color } } else { self.color };
        match self.kind {
            Value::Level { .. } => f.fill_rectangle(Point::new(0.0, bounds.height - 2.0), Size::new(bounds.width * frac, 2.0), c),
            Value::Pan => f.fill_rectangle(Point::new(bounds.width * frac - 1.0, bounds.height - 3.0), Size::new(2.0, 3.0), c),
        }
        f.fill_text(Text {
            content: self.text(),
            position: Point::new(bounds.width / 2.0, bounds.height / 2.0 - 1.0),
            color: if self.faint { DIM } else { TEXT },
            size: 12.0.into(),
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &DragState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.dragging.is_some() || cursor.is_over(bounds) {
            mouse::Interaction::ResizingVertically
        } else {
            mouse::Interaction::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_up_from_off_starts_at_minus_60() {
        let none = keyboard::Modifiers::empty();
        assert_eq!(step_db(OFF_DB, true, none, 0.0), -60.0);
        assert_eq!(step_db(OFF_DB, true, none, 6.0), -60.0);
        assert_eq!(step_db(OFF_DB, false, none, 6.0), OFF_DB);
        assert_eq!(step_db(-1.0, true, keyboard::Modifiers::CTRL, 0.0), 0.0);
    }

    #[test]
    fn releasing_shift_mid_drag_goes_on_from_where_the_drag_is() {
        use iced::widget::canvas::Program;
        let at = |x: f32, y: f32| mouse::Cursor::Available(Point::new(x, y));
        let mv = |y: f32| Event::Mouse(mouse::Event::CursorMoved { position: Point::new(0.0, y) });
        let mods = |m| Event::Keyboard(keyboard::Event::ModifiersChanged(m));
        let val = |a: Option<Action<f32>>| a.and_then(|a| a.into_inner().0);
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));

        let f = Fader::<f32> {
            db: -12.0,
            max: 6.0,
            color: TEAL,
            active: true,
            meters: vec![],
            meter_only: false,
            on_change: |db| db,
            on_clip: None,
            keys: true,
        };
        let mut st = FaderState::default();
        let b = Rectangle { x: 0.0, y: 0.0, width: 80.0, height: 302.0 };
        f.update(&mut st, &press, b, at(40.0, 200.0));
        f.update(&mut st, &mods(keyboard::Modifiers::SHIFT), b, at(40.0, 200.0));
        let fine = val(f.update(&mut st, &mv(50.0), b, at(40.0, 50.0))).unwrap();
        f.update(&mut st, &mods(keyboard::Modifiers::empty()), b, at(40.0, 50.0));
        let after = val(f.update(&mut st, &mv(49.0), b, at(40.0, 49.0))).unwrap();
        assert!(after - fine < 0.5, "fader: {fine} then {after}");

        let d = DragValue::<f32> {
            value: 0.0,
            kind: Value::Level { max: 12.0 },
            color: TEAL,
            faint: false,
            on_change: Box::new(|v| v),
            on_edit: 0.0,
        };
        let mut ds = DragState::default();
        let b = Rectangle { x: 0.0, y: 0.0, width: 64.0, height: 30.0 };
        d.update(&mut ds, &press, b, at(10.0, 15.0));
        d.update(&mut ds, &mods(keyboard::Modifiers::SHIFT), b, at(10.0, 15.0));
        let fine = val(d.update(&mut ds, &mv(-85.0), b, at(10.0, -85.0))).unwrap();
        d.update(&mut ds, &mods(keyboard::Modifiers::empty()), b, at(10.0, -85.0));
        let after = val(d.update(&mut ds, &mv(-86.0), b, at(10.0, -86.0))).unwrap();
        assert!(after - fine < 0.5, "trim: {fine} then {after}");
    }
}
