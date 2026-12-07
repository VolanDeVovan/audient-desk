//! The window's drawn controls (spec §8.6): the fader with its scale and
//! meter, the volume knob, the pan bar, number fields and level bars.
//!
//! While the mouse holds a control it shows its own value: the daemon's
//! echo of an earlier step must not pull it back. Every event a control
//! uses is captured, so a key or wheel step reaches one control only.

use std::cell::Cell;
use std::time::{Duration, Instant};

use iced::widget::canvas::{self, Action, Cache, Event, Frame, Geometry, Path, Stroke, Text, gradient};
use iced::{Color, Pixels, Point, Rectangle, Renderer, Size, Theme, alignment, keyboard, mouse};

use super::model::{fader_db, fader_pos, meter_pos};
use super::theme::{self, CLIP, CTL, HOT, LINE, LINE2, MONO, MONO5, OK, PANEL, TX, TX2, TX3, UI, WELL};
use crate::desk::OFF_DB;
use crate::desk::is_off;

const DOUBLE_CLICK: Duration = Duration::from_millis(350);
/// Pixels of touchpad scroll that make one wheel step.
const PIXELS_PER_STEP: f32 = 40.0;

/// One meter channel: the level now, the held peak, the latched clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub level: f32,
    pub peak: f32,
    pub clip: bool,
}

impl Bar {
    pub const SILENT: Bar = Bar { level: OFF_DB, peak: OFF_DB, clip: false };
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
    if is_off(v) { OFF_DB } else { v.min(max) }
}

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

fn label(content: String, at: Point, color: Color, size: f32, font: iced::Font, x: alignment::Horizontal) -> Text {
    Text {
        content,
        position: at,
        color,
        size: Pixels(size),
        font,
        align_x: x.into(),
        align_y: alignment::Vertical::Center,
        ..Text::default()
    }
}

/// The meter's colors from the bottom up; gray when the input is muted.
fn meter_fill(from: Point, to: Point, muted: bool) -> gradient::Linear {
    let g = gradient::Linear::new(from, to);
    if muted {
        let c = theme::alpha(Color::from_rgb(0.42, 0.43, 0.45), 0.55);
        return g.add_stop(0.0, c).add_stop(1.0, c);
    }
    g.add_stop(0.0, Color::from_rgb8(0x2f, 0x9e, 0x6b))
        .add_stop(0.6, OK)
        .add_stop(0.78, OK)
        .add_stop(0.86, HOT)
        .add_stop(0.94, HOT)
        .add_stop(1.0, CLIP)
}

// ---- fader ------------------------------------------------------------------

const LABELS: [(f32, &str); 7] = [(6.0, "+6"), (0.0, "0"), (-6.0, "−6"), (-12.0, "−12"), (-24.0, "−24"), (-48.0, "−48"), (OFF_DB, "−∞")];
/// Space above and below the travel: the cap's half height.
const TRAVEL_INSET: f32 = 14.0;
const PAD_TOP: f32 = 6.0;

/// The strip's fader beside its meter, on the scale +6 … −∞ that both read
/// against (spec §8.2).
pub struct Fader<'a, M> {
    /// `None`: a meter without a fader (Main mix, set by the knobs).
    pub db: Option<f32>,
    /// The highest value: +6 for sends, 0 for masters.
    pub max: f32,
    pub color: Color,
    /// The send is closed or at −∞: the cap is drawn faint.
    pub off: bool,
    /// The input is muted: the meter is gray.
    pub muted: bool,
    pub bars: Vec<Bar>,
    /// Width of one meter channel: 6, or 8 on a master.
    pub bar_w: f32,
    pub on_change: Box<dyn Fn(f32) -> M + 'a>,
    /// A click on a clip LED clears every clip LED.
    pub on_clip: Option<M>,
    /// The arrow keys move a focused fader: not under a sheet, nor while
    /// a field is typed in (spec §8.6).
    pub keys: bool,
}

#[derive(Default)]
pub struct FaderState {
    /// The press point and the position there.
    drag: Option<(f32, f32)>,
    /// The value shown while held.
    local: Option<f32>,
    focused: bool,
    mods: keyboard::Modifiers,
    last_press: Option<Instant>,
    wheel: f32,
    scale: Cache,
    body: Cache,
    body_key: Cell<Option<(u32, bool, bool)>>,
}

struct FaderLayout {
    scale: bool,
    x0: f32,
    fx: f32,
    mx: f32,
    top: f32,
    bot: f32,
}

impl<M> Fader<'_, M> {
    fn meter_w(&self) -> f32 {
        let n = self.bars.len() as f32;
        if n == 0.0 { 0.0 } else { n * self.bar_w + (n - 1.0) * 2.0 }
    }

    fn layout(&self, b: Size) -> FaderLayout {
        let fader = if self.db.is_some() { 22.0 + 4.0 } else { 0.0 };
        let full = 25.0 + 4.0 + fader + self.meter_w();
        // A narrow strip drops the numbers, never the fader.
        let scale = b.width >= full + 4.0;
        let total = if scale { full } else { fader + self.meter_w() };
        let x0 = ((b.width - total) / 2.0).floor().max(0.0);
        let fx = if scale { x0 + 29.0 } else { x0 };
        let mx = fx + fader;
        FaderLayout { scale, x0, fx, mx, top: PAD_TOP + TRAVEL_INSET, bot: b.height - TRAVEL_INSET }
    }

    fn value(&self, state: &FaderState) -> Option<f32> {
        state.local.or(self.db)
    }
}

impl<M: Clone> canvas::Program<M> for Fader<'_, M> {
    type State = FaderState;

    fn update(&self, state: &mut FaderState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<M>> {
        let l = self.layout(bounds.size());
        let travel = l.bot - l.top;
        let set = |state: &mut FaderState, db: f32| {
            let db = db.clamp(OFF_DB, self.max);
            state.local = state.drag.map(|_| db);
            Some(Action::publish((self.on_change)(db)).and_capture())
        };
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                // Shift changes the scale: the drag goes on from where it is,
                // or releasing Shift would multiply the distance by ten.
                if let (Some((y0, p0)), Some(c)) = (state.drag, cursor.land().position())
                    && m.shift() != state.mods.shift()
                {
                    let scale = if state.mods.shift() { 0.1 } else { 1.0 };
                    let p = (p0 - (c.y - bounds.y - y0) / travel * scale).clamp(0.0, 1.0);
                    state.drag = Some((c.y - bounds.y, p));
                }
                state.mods = *m;
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(p) = cursor.position_in(bounds) else {
                    state.focused = false;
                    return None;
                };
                if p.y < PAD_TOP + 7.0 && p.x >= l.mx && p.x < l.mx + self.meter_w() {
                    return self.on_clip.clone().map(|m| Action::publish(m).and_capture());
                }
                let db = self.db?;
                state.focused = true;
                let now = Instant::now();
                let double = state.last_press.is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);
                state.last_press = Some(now);
                if state.mods.control() {
                    return set(state, OFF_DB);
                }
                if double {
                    state.drag = None;
                    return set(state, 0.0);
                }
                // A press anywhere starts a drag from the current value: a
                // stray click near the top must not jump to +6 dB.
                state.drag = Some((p.y, fader_pos(db)));
                state.local = Some(db);
                Some(Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // The press point came from the cursor, which a scrollable
                // translates; the event position is not translated.
                let y = cursor.land().position()?.y;
                let (y0, p0) = state.drag?;
                let scale = if state.mods.shift() { 0.1 } else { 1.0 };
                let p = (p0 - (y - bounds.y - y0) / travel * scale).clamp(0.0, 1.0);
                set(state, fader_db(p))
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.drag.take()?;
                state.local = None;
                Some(Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                cursor.position_in(bounds)?;
                let db = self.value(state)?;
                let up = wheel_dir(delta, &mut state.wheel)?;
                set(state, step_db(db, up, state.mods, self.max))
            }
            Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(k), modifiers, .. }) if state.focused && self.keys => {
                let db = self.value(state)?;
                let up = match k {
                    keyboard::key::Named::ArrowUp => true,
                    keyboard::key::Named::ArrowDown => false,
                    keyboard::key::Named::Escape => {
                        state.focused = false;
                        return Some(Action::request_redraw());
                    }
                    _ => return None,
                };
                set(state, step_db(db, up, *modifiers, self.max))
            }
            _ => None,
        }
    }

    fn draw(&self, state: &FaderState, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let l = self.layout(bounds.size());
        let y = |p: f32| l.bot - p * (l.bot - l.top);
        let has_fader = self.db.is_some();
        // The scale and the slot change only with the size.
        let scale = state.scale.draw(renderer, bounds.size(), |f| {
            if l.scale {
                for (db, s) in LABELS {
                    let c = if db == 0.0 { TX } else { TX3 };
                    f.fill_text(label(s.into(), Point::new(l.x0 + 25.0, y(fader_pos(db))), c, 13.0, MONO, alignment::Horizontal::Right));
                }
            }
            if has_fader {
                let slot = Path::rounded_rectangle(
                    Point::new(l.fx + 9.0, PAD_TOP + 8.0),
                    Size::new(4.0, bounds.height - PAD_TOP - 16.0),
                    2.0.into(),
                );
                f.fill(&slot, WELL);
                f.stroke(&slot, Stroke::default().with_color(LINE).with_width(1.0));
                for (db, _) in LABELS {
                    let z = db == 0.0;
                    f.fill_rectangle(
                        Point::new(l.fx, y(fader_pos(db))),
                        Size::new(if z { 5.0 } else { 4.0 }, 1.0),
                        if z { TX2 } else { LINE2 },
                    );
                }
            }
        });
        let mut out = vec![scale];
        if let Some(db) = self.value(state) {
            let key = (db.to_bits(), self.off, state.focused);
            if state.body_key.get() != Some(key) {
                state.body.clear();
                state.body_key.set(Some(key));
            }
            let fx = l.fx;
            let (color, off, focused) = (self.color, self.off, state.focused);
            out.push(state.body.draw(renderer, bounds.size(), |f| {
                let cy = y(fader_pos(db));
                f.fill_rectangle(Point::new(fx + 9.0, cy), Size::new(4.0, l.bot + 6.0 - cy), theme::alpha(color, 0.5));
                f.fill(
                    &Path::rounded_rectangle(Point::new(fx + 1.0, cy - 11.0), Size::new(20.0, 28.0), 3.0.into()),
                    theme::alpha(Color::BLACK, 0.45),
                );
                let cap = Path::rounded_rectangle(Point::new(fx + 1.0, cy - 14.0), Size::new(20.0, 28.0), 3.0.into());
                let g = gradient::Linear::new(Point::new(0.0, cy - 14.0), Point::new(0.0, cy + 14.0));
                let g = if off {
                    g.add_stop(0.0, Color::from_rgb8(0x3c, 0x3f, 0x49)).add_stop(1.0, Color::from_rgb8(0x2c, 0x2e, 0x36))
                } else {
                    g.add_stop(0.0, Color::from_rgb8(0x5a, 0x5e, 0x6c))
                        .add_stop(0.46, Color::from_rgb8(0x3c, 0x3f, 0x4a))
                        .add_stop(0.54, Color::from_rgb8(0x30, 0x32, 0x3b))
                        .add_stop(1.0, Color::from_rgb8(0x3e, 0x41, 0x4c))
                };
                f.fill(&cap, g);
                // A focused fader takes the arrow keys; its cap shows it.
                let edge = if focused { theme::FOCUS } else { Color::from_rgb8(0x0a, 0x0b, 0x0d) };
                f.stroke(&cap, Stroke::default().with_color(edge).with_width(1.0));
                f.fill_rectangle(Point::new(fx + 3.0, cy - 13.0), Size::new(16.0, 1.0), Color::from_rgba(1.0, 1.0, 1.0, 0.18));
                f.fill_rectangle(Point::new(fx + 3.0, cy - 1.0), Size::new(16.0, 2.0), theme::alpha(color, if off { 0.45 } else { 1.0 }));
            }));
        }
        // The meter moves every frame: drawn fresh, in its own layer.
        let mut f = Frame::new(renderer, bounds.size());
        let (mt, mb) = (PAD_TOP + 8.0, bounds.height - 8.0);
        for (k, m) in self.bars.iter().enumerate() {
            let x = l.mx + k as f32 * (self.bar_w + 2.0);
            f.fill(
                &Path::rounded_rectangle(Point::new(x, PAD_TOP), Size::new(self.bar_w, 5.0), 1.0.into()),
                if m.clip { CLIP } else { Color::from_rgb8(0x26, 0x28, 0x2f) },
            );
            f.fill_rectangle(Point::new(x, mt), Size::new(self.bar_w, mb - mt), WELL);
            let p = meter_pos(m.level);
            if p > 0.0 {
                let ly = mb - p * (mb - mt);
                f.fill_rectangle(
                    Point::new(x, ly),
                    Size::new(self.bar_w, mb - ly),
                    meter_fill(Point::new(0.0, mb), Point::new(0.0, mt), self.muted),
                );
                let mut s = mb - 3.0;
                while s > ly {
                    f.fill_rectangle(Point::new(x, s + 2.0), Size::new(self.bar_w, 1.0), WELL);
                    s -= 3.0;
                }
            }
            if m.peak > -66.0 {
                let c = theme::alpha(Color::from_rgb8(0xdf, 0xe2, 0xe8), if self.muted { 0.3 } else { 1.0 });
                f.fill_rectangle(Point::new(x, mb - meter_pos(m.peak) * (mb - mt)), Size::new(self.bar_w, 2.0), c);
            }
        }
        out.push(f.into_geometry());
        out
    }

    fn mouse_interaction(&self, state: &FaderState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if self.db.is_none() {
            mouse::Interaction::default()
        } else if state.drag.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::ResizingVertically
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---- knob -------------------------------------------------------------------

const KNOB_MIN: f32 = -60.0;

fn knob_frac(db: f32) -> f32 {
    ((db - KNOB_MIN) / -KNOB_MIN).clamp(0.0, 1.0)
}

/// A volume knob, −∞ to 0 dB: drag up and down, or the wheel.
pub struct Knob<'a, M> {
    /// `None`: the value is not known; no pointer is drawn (spec §8.3).
    pub db: Option<f32>,
    pub big: bool,
    pub muted: bool,
    pub label: String,
    pub unit: String,
    pub on_change: Box<dyn Fn(f32) -> M + 'a>,
    /// A wheel notch: a step the daemon resolves from what it knows.
    pub on_step: Box<dyn Fn(f32) -> M + 'a>,
}

#[derive(Default)]
pub struct KnobState {
    drag: Option<(f32, f32)>,
    local: Option<f32>,
    wheel: f32,
    face: Cache,
}

impl<M> Knob<'_, M> {
    pub fn size(big: bool) -> f32 {
        if big { 104.0 } else { 76.0 }
    }
}

impl<M: Clone> canvas::Program<M> for Knob<'_, M> {
    type State = KnobState;

    fn update(&self, state: &mut KnobState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<M>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                // An unknown volume starts from the bottom, as the CLI's step does.
                state.drag = Some((p.y, self.db.unwrap_or(OFF_DB).max(KNOB_MIN)));
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let y = cursor.land().position()?.y;
                let (y0, d0) = state.drag?;
                let db = (d0 - (y - bounds.y - y0) * 0.25).clamp(KNOB_MIN - 0.5, 0.0);
                let db = if db < KNOB_MIN { OFF_DB } else { (db * 2.0).round() / 2.0 };
                state.local = Some(db);
                Some(Action::publish((self.on_change)(db)).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.drag.take()?;
                state.local = None;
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

    fn draw(&self, state: &KnobState, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        use std::f32::consts::PI;
        let c = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let r = bounds.width.min(bounds.height) / 2.0;
        let big = self.big;
        let inset = if big { 12.0 } else { 10.0 };
        let face = state.face.draw(renderer, bounds.size(), |f| {
            f.fill(&Path::circle(Point::new(c.x, c.y + 4.0), r - inset), theme::alpha(Color::BLACK, 0.45));
            let disc = Path::circle(c, r - inset);
            let g = gradient::Linear::new(Point::new(0.0, inset), Point::new(0.0, bounds.height - inset))
                .add_stop(0.0, Color::from_rgb8(0x2e, 0x30, 0x38))
                .add_stop(0.7, Color::from_rgb8(0x1f, 0x20, 0x26));
            f.fill(&disc, g);
            f.stroke(&disc, Stroke::default().with_color(Color::from_rgb8(0x0a, 0x0b, 0x0d)).with_width(1.0));
        });
        let mut f = Frame::new(renderer, bounds.size());
        let w = if big { 6.0 } else { 5.0 };
        let rr = r - w / 2.0;
        let start = 0.75 * PI;
        let arc = |to: f32| {
            Path::new(|p| {
                p.arc(canvas::path::Arc {
                    center: c,
                    radius: rr,
                    start_angle: iced::Radians(start),
                    end_angle: iced::Radians(start + 1.5 * PI * to),
                })
            })
        };
        f.stroke(&arc(1.0), Stroke::default().with_color(CTL).with_width(w));
        let db = state.local.or(self.db);
        if let Some(db) = db {
            let frac = knob_frac(db);
            if frac > 0.0 {
                let fill = if self.muted { theme::MUTED_RING } else { theme::MIX[0] };
                f.stroke(&arc(frac), Stroke::default().with_color(fill).with_width(w));
            }
            let a = start + 1.5 * PI * frac;
            let pr = r - 3.0;
            let p = Point::new(c.x + pr * a.cos(), c.y + pr * a.sin());
            let d = if big { 4.0 } else { 3.5 };
            f.fill(&Path::circle(p, d + 2.0), PANEL);
            f.fill(&Path::circle(p, d), if self.muted { theme::MUTE } else { Color::WHITE });
        }
        let lc = if self.muted { theme::MUTE } else { TX };
        let has_unit = !self.unit.is_empty();
        let ly = if has_unit { c.y - if big { 7.0 } else { 6.0 } } else { c.y };
        f.fill_text(label(
            self.label.clone(),
            Point::new(c.x, ly),
            lc,
            if big { 24.0 } else { 15.0 },
            MONO5,
            alignment::Horizontal::Center,
        ));
        if has_unit {
            f.fill_text(label(
                self.unit.clone(),
                Point::new(c.x, c.y + if big { 15.0 } else { 12.0 }),
                TX3,
                13.0,
                UI,
                alignment::Horizontal::Center,
            ));
        }
        vec![face, f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &KnobState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.drag.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::ResizingVertically
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---- pan --------------------------------------------------------------------

/// A send's pan: drag sideways, the wheel, double click for the center.
pub struct Pan<'a, M> {
    /// −1 left … +1 right.
    pub pan: f32,
    pub on_change: Box<dyn Fn(f32) -> M + 'a>,
}

#[derive(Default)]
pub struct PanState {
    drag: Option<(f32, f32)>,
    local: Option<f32>,
    last_press: Option<Instant>,
    wheel: f32,
    mods: keyboard::Modifiers,
}

fn round_pan(p: f32) -> f32 {
    (p.clamp(-1.0, 1.0) * 100.0).round() / 100.0
}

impl<M: Clone> canvas::Program<M> for Pan<'_, M> {
    type State = PanState;

    fn update(&self, state: &mut PanState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<M>> {
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                state.mods = *m;
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                let now = Instant::now();
                let double = state.last_press.is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);
                state.last_press = Some(now);
                if double || state.mods.control() {
                    state.drag = None;
                    return Some(Action::publish((self.on_change)(0.0)).and_capture());
                }
                state.drag = Some((p.x, self.pan));
                state.local = Some(self.pan);
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let x = cursor.land().position()?.x;
                let (x0, p0) = state.drag?;
                let fine = if state.mods.shift() { 0.1 } else { 1.0 };
                let p = round_pan(p0 + (x - bounds.x - x0) / bounds.width.max(1.0) * 2.0 * fine);
                state.local = Some(p);
                Some(Action::publish((self.on_change)(p)).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.drag.take()?;
                state.local = None;
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                cursor.position_in(bounds)?;
                let up = wheel_dir(delta, &mut state.wheel)?;
                let s = if state.mods.shift() { 0.01 } else { 0.05 };
                Some(Action::publish((self.on_change)(round_pan(self.pan + if up { s } else { -s }))).and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, state: &PanState, renderer: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, b.size());
        let tr = Path::rounded_rectangle(Point::new(0.5, 6.0), Size::new(b.width - 1.0, 2.0), 1.0.into());
        f.fill(&tr, WELL);
        f.stroke(&tr, Stroke::default().with_color(LINE).with_width(1.0));
        f.fill_rectangle(Point::new((b.width / 2.0).floor(), 3.0), Size::new(1.0, 8.0), LINE2);
        let pan = state.local.unwrap_or(self.pan);
        let x = (b.width - 4.0) * (0.5 + pan / 2.0) + 2.0;
        f.fill(&Path::rounded_rectangle(Point::new(x - 2.0, 1.0), Size::new(4.0, 12.0), 2.0.into()), TX);
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &PanState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.drag.is_some() || cursor.is_over(bounds) {
            mouse::Interaction::ResizingHorizontally
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---- splitter ---------------------------------------------------------------

/// The left edge of a column on the right: drag it sideways to change the
/// column's width, double click for `reset`. The column grows to the left,
/// so the width grows as the cursor moves left.
pub struct Splitter<'a, M> {
    pub width: f32,
    pub reset: f32,
    /// The new width, and `true` when the button is let go.
    pub on_change: Box<dyn Fn(f32, bool) -> M + 'a>,
}

#[derive(Default)]
pub struct SplitterState {
    /// The cursor's x and the width when the button went down.
    drag: Option<(f32, f32)>,
    last: f32,
    last_press: Option<Instant>,
}

impl<M: Clone> canvas::Program<M> for Splitter<'_, M> {
    type State = SplitterState;

    fn update(&self, state: &mut SplitterState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<M>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                cursor.position_in(bounds)?;
                let now = Instant::now();
                let double = state.last_press.is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);
                state.last_press = Some(now);
                if double {
                    state.drag = None;
                    return Some(Action::publish((self.on_change)(self.reset, true)).and_capture());
                }
                state.drag = Some((cursor.position()?.x, self.width));
                state.last = self.width;
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let (x0, w0) = state.drag?;
                state.last = (w0 + x0 - position.x).round();
                Some(Action::publish((self.on_change)(state.last, false)).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.drag.take()?;
                Some(Action::publish((self.on_change)(state.last, true)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, state: &SplitterState, renderer: &Renderer, _: &Theme, b: Rectangle, cursor: mouse::Cursor) -> Vec<Geometry> {
        if state.drag.is_none() && !cursor.is_over(b) {
            return Vec::new();
        }
        let mut f = Frame::new(renderer, b.size());
        f.fill_rectangle(Point::ORIGIN, Size::new(2.0, b.height), LINE2);
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &SplitterState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.drag.is_some() || cursor.is_over(bounds) {
            mouse::Interaction::ResizingHorizontally
        } else {
            mouse::Interaction::default()
        }
    }
}

// ---- number field -----------------------------------------------------------

/// What a [`Number`] edits and how a drag moves it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumKind {
    /// A level on the fader's law, −∞ to `max`: the Matrix cells.
    Level { max: f32 },
    /// A plain range in dB, a quarter dB a pixel: Quieter depth, trim.
    Range { min: f32, max: f32, step: f32 },
}

/// A number in a well: drag up and down or the wheel; a double click types
/// it when `on_edit` is set.
pub struct Number<'a, M> {
    pub value: f32,
    pub kind: NumKind,
    pub text: fn(f32) -> String,
    /// A unit after the number, in the UI font.
    pub unit: Option<&'static str>,
    /// Faint: a closed send or a muted input.
    pub faint: bool,
    pub on_change: Box<dyn Fn(f32) -> M + 'a>,
    pub on_edit: Option<M>,
}

#[derive(Default)]
pub struct NumberState {
    drag: Option<(f32, f32)>,
    local: Option<f32>,
    mods: keyboard::Modifiers,
    last_press: Option<Instant>,
    wheel: f32,
}

impl<M> Number<'_, M> {
    fn moved(&self, start: f32, dy: f32, fine: bool) -> f32 {
        let k = if fine { 0.1 } else { 1.0 };
        match self.kind {
            NumKind::Level { max } => fader_db((fader_pos(start) - dy * k / 300.0).clamp(0.0, 1.0)).min(max),
            NumKind::Range { min, max, step } => {
                let v = (start - dy * k * 0.25).clamp(min, max);
                (v / step).round() * step
            }
        }
    }

    fn stepped(&self, v: f32, up: bool, mods: keyboard::Modifiers) -> f32 {
        match self.kind {
            NumKind::Level { max } => step_db(v, up, mods, max),
            NumKind::Range { min, max, step } => {
                // Shift is the field's own step: a field shown in whole dB
                // has nothing finer.
                let s = if mods.shift() { step } else { step.max(1.0) };
                ((v + if up { s } else { -s }).clamp(min, max) * 10.0).round() / 10.0
            }
        }
    }
}

impl<M: Clone> canvas::Program<M> for Number<'_, M> {
    type State = NumberState;

    fn update(&self, state: &mut NumberState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<M>> {
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                // As on the fader: Shift re-anchors the drag where it is.
                if let (Some((y0, v0)), Some(c)) = (state.drag, cursor.land().position())
                    && m.shift() != state.mods.shift()
                {
                    let v = self.moved(v0, c.y - bounds.y - y0, state.mods.shift());
                    state.drag = Some((c.y - bounds.y, v));
                }
                state.mods = *m;
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                let now = Instant::now();
                let double = state.last_press.is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);
                state.last_press = Some(now);
                if double && let Some(e) = &self.on_edit {
                    state.drag = None;
                    return Some(Action::publish(e.clone()).and_capture());
                }
                if state.mods.control() && matches!(self.kind, NumKind::Level { .. }) {
                    return Some(Action::publish((self.on_change)(OFF_DB)).and_capture());
                }
                state.drag = Some((p.y, self.value));
                state.local = Some(self.value);
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let y = cursor.land().position()?.y;
                let (y0, v0) = state.drag?;
                let v = self.moved(v0, y - bounds.y - y0, state.mods.shift());
                state.local = Some(v);
                Some(Action::publish((self.on_change)(v)).and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.drag.take()?;
                state.local = None;
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                cursor.position_in(bounds)?;
                let up = wheel_dir(delta, &mut state.wheel)?;
                Some(Action::publish((self.on_change)(self.stepped(self.value, up, state.mods))).and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, state: &NumberState, renderer: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, b.size());
        let well = Path::rounded_rectangle(Point::new(0.5, 0.5), Size::new(b.width - 1.0, b.height - 1.0), 4.0.into());
        f.fill(&well, WELL);
        f.stroke(&well, Stroke::default().with_color(if state.drag.is_some() { LINE2 } else { LINE }).with_width(1.0));
        let v = state.local.unwrap_or(self.value);
        let s = (self.text)(v);
        let inf = s == "−∞";
        let color = if self.faint || inf { TX3 } else { TX };
        let mid = b.height / 2.0;
        match self.unit {
            Some(u) => {
                // Number and unit centered together, as one line.
                let nw = s.chars().count() as f32 * 7.8;
                let uw = u.chars().count() as f32 * 7.6;
                let x = ((b.width - nw - 5.0 - uw) / 2.0).max(4.0);
                f.fill_text(label(s, Point::new(x, mid), color, 13.0, MONO, alignment::Horizontal::Left));
                f.fill_text(label(u.into(), Point::new(x + nw + 5.0, mid), TX3, 13.0, UI, alignment::Horizontal::Left));
            }
            None => f.fill_text(label(s, Point::new(b.width / 2.0, mid), color, 13.0, MONO, alignment::Horizontal::Center)),
        }
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &NumberState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.drag.is_some() || cursor.is_over(bounds) { mouse::Interaction::ResizingVertically } else { mouse::Interaction::default() }
    }
}

// ---- level bars -------------------------------------------------------------

/// Horizontal level bars, one per channel: mix tabs, the Inputs table, the
/// Matrix, an output's source.
pub struct Bars {
    pub levels: Vec<f32>,
    /// Height of one bar.
    pub thick: f32,
}

impl<M> canvas::Program<M> for Bars {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, b.size());
        for (k, lv) in self.levels.iter().enumerate() {
            let y = k as f32 * (self.thick + 2.0);
            f.fill_rectangle(Point::new(0.0, y), Size::new(b.width, self.thick), WELL);
            let w = (meter_pos(*lv) * b.width).round();
            if w > 0.0 {
                f.fill_rectangle(Point::new(0.0, y), Size::new(w, self.thick), meter_fill(Point::ORIGIN, Point::new(b.width, 0.0), false));
                let mut x = 2.0;
                while x < w {
                    f.fill_rectangle(Point::new(x, y), Size::new(1.0, self.thick), WELL);
                    x += 3.0;
                }
            }
        }
        vec![f.into_geometry()]
    }
}

impl Bars {
    pub fn height(n: usize, thick: f32) -> f32 {
        n as f32 * thick + n.saturating_sub(1) as f32 * 2.0
    }
}

/// The thin vertical meters of a folded group.
pub struct Minis {
    pub levels: Vec<f32>,
}

impl<M> canvas::Program<M> for Minis {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, b: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, b.size());
        let n = self.levels.len() as f32;
        let x0 = ((b.width - (n * 4.0 - 2.0)) / 2.0).floor();
        for (k, lv) in self.levels.iter().enumerate() {
            let x = x0 + k as f32 * 4.0;
            let r = Path::rounded_rectangle(Point::new(x, 0.0), Size::new(2.0, b.height), 1.0.into());
            f.fill(&r, WELL);
            f.stroke(&r, Stroke::default().with_color(LINE).with_width(0.5));
            let h = meter_pos(*lv) * b.height;
            if h > 0.0 {
                f.fill_rectangle(Point::new(x, b.height - h), Size::new(2.0, h), OK);
            }
        }
        vec![f.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::canvas::Program;

    fn at(x: f32, y: f32) -> mouse::Cursor {
        mouse::Cursor::Available(Point::new(x, y))
    }
    fn mv(y: f32) -> Event {
        Event::Mouse(mouse::Event::CursorMoved { position: Point::new(0.0, y) })
    }
    fn mods(m: keyboard::Modifiers) -> Event {
        Event::Keyboard(keyboard::Event::ModifiersChanged(m))
    }
    fn val(a: Option<Action<f32>>) -> Option<f32> {
        a.and_then(|a| a.into_inner().0)
    }
    const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

    fn fader(db: f32) -> Fader<'static, f32> {
        Fader {
            db: Some(db),
            max: 6.0,
            color: TX,
            off: false,
            muted: false,
            bars: vec![],
            bar_w: 6.0,
            on_change: Box::new(|d| d),
            on_clip: None,
            keys: true,
        }
    }

    #[test]
    fn a_step_up_from_off_starts_at_minus_60() {
        let none = keyboard::Modifiers::empty();
        assert_eq!(step_db(OFF_DB, true, none, 0.0), -60.0);
        assert_eq!(step_db(OFF_DB, false, none, 6.0), OFF_DB);
        assert_eq!(step_db(-1.0, true, keyboard::Modifiers::CTRL, 0.0), 0.0);
    }

    #[test]
    fn a_held_fader_shows_its_own_value_and_lets_go_on_release() {
        let f = fader(-12.0);
        let mut st = FaderState::default();
        let b = Rectangle { x: 0.0, y: 0.0, width: 90.0, height: 400.0 };
        f.update(&mut st, &PRESS, b, at(40.0, 200.0));
        let v = val(f.update(&mut st, &mv(150.0), b, at(40.0, 150.0))).unwrap();
        assert!(v > -12.0);
        // The daemon's echo still says −12: the drag shows what it set.
        assert_eq!(f.value(&st), Some(v));
        let up = f.update(&mut st, &RELEASE, b, at(40.0, 150.0));
        assert!(up.is_some());
        assert_eq!(f.value(&st), Some(-12.0));
    }

    #[test]
    fn controls_capture_what_they_use() {
        let f = fader(-12.0);
        let mut st = FaderState::default();
        let b = Rectangle { x: 0.0, y: 0.0, width: 90.0, height: 400.0 };
        f.update(&mut st, &PRESS, b, at(40.0, 200.0));
        f.update(&mut st, &RELEASE, b, at(40.0, 200.0));
        let key = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::ArrowUp),
            modified_key: keyboard::Key::Named(keyboard::key::Named::ArrowUp),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::ArrowUp),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let (msg, _, status) = f.update(&mut st, &key, b, at(40.0, 200.0)).unwrap().into_inner();
        assert_eq!(msg, Some(-11.0));
        assert_eq!(status, iced::event::Status::Captured);
    }

    #[test]
    fn releasing_shift_mid_drag_goes_on_from_where_the_drag_is() {
        let f = fader(-12.0);
        let mut st = FaderState::default();
        let b = Rectangle { x: 0.0, y: 0.0, width: 90.0, height: 330.0 };
        f.update(&mut st, &PRESS, b, at(40.0, 200.0));
        f.update(&mut st, &mods(keyboard::Modifiers::SHIFT), b, at(40.0, 200.0));
        let fine = val(f.update(&mut st, &mv(50.0), b, at(40.0, 50.0))).unwrap();
        f.update(&mut st, &mods(keyboard::Modifiers::empty()), b, at(40.0, 50.0));
        let after = val(f.update(&mut st, &mv(49.0), b, at(40.0, 49.0))).unwrap();
        assert!(after - fine < 0.5, "fader: {fine} then {after}");

        let d = Number::<f32> {
            value: 0.0,
            kind: NumKind::Range { min: -12.0, max: 6.0, step: 0.1 },
            text: |v| v.to_string(),
            unit: None,
            faint: false,
            on_change: Box::new(|v| v),
            on_edit: None,
        };
        let mut ds = NumberState::default();
        let b = Rectangle { x: 0.0, y: 0.0, width: 64.0, height: 30.0 };
        d.update(&mut ds, &PRESS, b, at(10.0, 15.0));
        d.update(&mut ds, &mods(keyboard::Modifiers::SHIFT), b, at(10.0, 15.0));
        let fine = val(d.update(&mut ds, &mv(-5.0), b, at(10.0, -5.0))).unwrap();
        d.update(&mut ds, &mods(keyboard::Modifiers::empty()), b, at(10.0, -5.0));
        let after = val(d.update(&mut ds, &mv(-6.0), b, at(10.0, -6.0))).unwrap();
        assert!(after - fine < 0.5, "trim: {fine} then {after}");
    }
}
