//! Undo and redo (spec §5.5): per daemon session, shared by every client.
//! One gesture is one record. Volume belongs to the knob, and Talk and a
//! mix solo last until switched off: an undo never takes them back.

use std::time::{Duration, Instant};

use serde_json::Value;

use super::Desk;

const LIMIT: usize = 200;

/// A pause longer than this between two moves of one control starts a new
/// record.
const GESTURE_GAP: Duration = Duration::from_millis(1500);

/// One gesture: the desk before and right after it.
#[derive(Debug, Clone)]
struct Step {
    what: String,
    before: Desk,
    after: Desk,
    /// The control a drag moves, and when it last moved.
    gesture: Option<(String, Instant)>,
}

#[derive(Debug, Clone, Default)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
}

impl History {
    /// Remember the change named `what`, from `before` to `after`.
    pub fn record(&mut self, what: String, before: Desk, after: Desk) {
        self.record_gesture(what, None, before, after);
    }

    /// Like `record`, but a move of the same control soon after the last
    /// one extends that record instead of adding one.
    pub fn record_gesture(&mut self, what: String, gesture: Option<String>, before: Desk, after: Desk) {
        let now = Instant::now();
        // A move extends the record only if nothing else changed since the
        // last one: a panel press in between (Mute speakers) must not end up
        // inside the gesture, where undo would take it back.
        if let (Some(g), Some(last)) = (&gesture, self.undo.last_mut())
            && self.redo.is_empty()
            && last.gesture.as_ref().is_some_and(|(k, t)| k == g && now.duration_since(*t) < GESTURE_GAP)
            && same_but_volume(&last.after, &before)
        {
            last.after = after;
            last.what = what;
            last.gesture = Some((g.clone(), now));
            return;
        }
        if self.undo.len() == LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(Step { what, before, after, gesture: gesture.map(|g| (g, now)) });
        self.redo.clear();
    }

    pub fn can_undo(&self) -> Option<&str> {
        self.undo.last().map(|s| s.what.as_str())
    }

    pub fn can_redo(&self) -> Option<&str> {
        self.redo.last().map(|s| s.what.as_str())
    }

    pub fn undo(&mut self, current: &Desk) -> Option<(String, Desk)> {
        let step = self.undo.pop()?;
        let d = step_back(current, &step.after, &step.before);
        self.redo.push(Step { gesture: None, ..step.clone() });
        Some((step.what, d))
    }

    pub fn redo(&mut self, current: &Desk) -> Option<(String, Desk)> {
        let step = self.redo.pop()?;
        let d = step_back(current, &step.before, &step.after);
        self.undo.push(Step { gesture: None, ..step.clone() });
        Some((step.what, d))
    }
}

/// Move `current` from `from` to `to`, but only in the fields the gesture
/// changed and nobody changed since: what the panel or the kernel set in
/// the meantime (Mute speakers on the knob, a master from ALSA) stays.
/// Volume belongs to the knob and always stays.
fn step_back(current: &Desk, from: &Desk, to: &Desk) -> Desk {
    let (c, f, t) = (json(current), json(from), json(to));
    let merged = merge(&c, &f, &t);
    let mut d: Desk = serde_json::from_value(merged).unwrap_or_else(|_| current.clone());
    keep_momentary(&mut d, current);
    d
}

/// Take the volumes, Talk and the mix solo from `from`.
fn keep_momentary(d: &mut Desk, from: &Desk) {
    let (m, f) = (&mut d.monitor, &from.monitor);
    m.level = f.level;
    m.level_origin = f.level_origin;
    m.phones = f.phones;
    m.phones_origin = f.phones_origin;
    m.knob_last = f.knob_last.clone();
    m.talkback = f.talkback;
    m.solo = f.solo.clone();
}

/// Equal apart from what an undo never takes back.
fn same_but_volume(a: &Desk, b: &Desk) -> bool {
    let mut a = a.clone();
    keep_momentary(&mut a, b);
    a == *b
}

fn json(d: &Desk) -> Value {
    serde_json::to_value(d).unwrap_or(Value::Null)
}

fn merge(cur: &Value, from: &Value, to: &Value) -> Value {
    match (cur, from, to) {
        // Objects with the same keys merge field by field; a change of enum
        // variant (an output from a mix to a computer pair) is a leaf.
        (Value::Object(c), Value::Object(f), Value::Object(t)) if c.keys().eq(f.keys()) && f.keys().eq(t.keys()) => Value::Object(
            c.iter()
                .map(|(k, cv)| {
                    (
                        k.clone(),
                        match (f.get(k), t.get(k)) {
                            (Some(fv), Some(tv)) => merge(cv, fv, tv),
                            _ => cv.clone(),
                        },
                    )
                })
                .collect(),
        ),
        (Value::Array(c), Value::Array(f), Value::Array(t)) if c.len() == f.len() && f.len() == t.len() => {
            Value::Array(c.iter().zip(f).zip(t).map(|((cv, fv), tv)| merge(cv, fv, tv)).collect())
        }
        // A leaf, or a list whose length changed: take the gesture's side
        // only if nothing moved it since.
        _ if cur == from => to.clone(),
        _ => cur.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::ops::{Op, apply};
    use crate::profile::by_model;

    #[test]
    fn undo_reverts_an_output_moved_to_another_kind_of_source() {
        use crate::desk::OutSource;
        let p = by_model("id14mk2").unwrap();
        for (output, source) in [
            ("speakers", OutSource::Direct("computer12".into())),
            ("phones", OutSource::Sides(crate::desk::Side::Mono("a".into()), crate::desk::Side::Mono("b".into()))),
            ("phones", OutSource::Mix("a".into())),
        ] {
            let mut h = History::default();
            let mut d = Desk::factory(&p);
            let before = d.clone();
            apply(&p, &mut d, &Op::OutputSource { output: output.into(), source: source.clone(), confirmed: true }).unwrap();
            h.record("source".into(), before.clone(), d.clone());
            let (_, undone) = h.undo(&d).unwrap();
            assert_eq!(undone.output(output).unwrap().source, before.output(output).unwrap().source, "{output}");
            let (_, redone) = h.redo(&undone).unwrap();
            assert_eq!(redone.output(output).unwrap().source, source, "{output}");
        }
    }

    #[test]
    fn undo_and_redo_one_gesture_at_a_time_keeping_volume() {
        let p = by_model("id14mk2").unwrap();
        let mut h = History::default();
        let mut d = Desk::factory(&p);
        let op = Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -6.0 };
        let before = d.clone();
        apply(&p, &mut d, &op).unwrap();
        h.record(op.describe(), before.clone(), d.clone());
        apply(&p, &mut d, &Op::MonitorLevel { db: -20.0 }).unwrap();
        let (what, undone) = h.undo(&d).unwrap();
        assert!(what.contains("mic1"));
        assert_eq!(undone.inputs[0].sends[1], before.inputs[0].sends[1]);
        assert_eq!(undone.monitor.level, -20.0, "undo leaves the volume");
        let (_, redone) = h.redo(&undone).unwrap();
        assert_eq!(redone.inputs[0].sends[1].level, -6.0);
        assert!(h.redo(&redone).is_none());
        // A new change after an undo drops the redo branch.
        h.undo(&redone).unwrap();
        h.record("x".into(), redone.clone(), redone.clone());
        assert!(h.can_redo().is_none());
    }

    #[test]
    fn a_drag_is_one_record() {
        let p = by_model("id14mk2").unwrap();
        let mut h = History::default();
        let mut d = Desk::factory(&p);
        let start = d.inputs[0].sends[1].level;
        for db in [-3.0, -6.0, -9.0] {
            let op = Op::SendLevel { input: "mic1".into(), mix: "a".into(), db };
            let before = d.clone();
            apply(&p, &mut d, &op).unwrap();
            h.record_gesture(op.describe(), op.gesture(), before, d.clone());
        }
        let (_, undone) = h.undo(&d).unwrap();
        assert_eq!(undone.inputs[0].sends[1].level, start);
        assert!(h.can_undo().is_none());
    }

    #[test]
    fn a_panel_press_inside_a_drag_is_not_undone() {
        let p = by_model("id14mk2").unwrap();
        let mut h = History::default();
        let mut d = Desk::factory(&p);
        let mv = |h: &mut History, d: &mut Desk, db: f32| {
            let op = Op::SendLevel { input: "computer1".into(), mix: "main".into(), db };
            let before = d.clone();
            apply(&p, d, &op).unwrap();
            h.record_gesture(op.describe(), op.gesture(), before, d.clone());
        };
        mv(&mut h, &mut d, -3.0);
        d.monitor.cut = true;
        mv(&mut h, &mut d, -6.0);
        let (_, undone) = h.undo(&d).unwrap();
        assert!(undone.monitor.cut, "Mute speakers from the panel stays on");
    }

    #[test]
    fn undo_leaves_what_the_panel_changed_since() {
        let p = by_model("id14mk2").unwrap();
        let mut h = History::default();
        let mut d = Desk::factory(&p);
        let before = d.clone();
        apply(&p, &mut d, &Op::Mute { input: "mic2".into(), on: true }).unwrap();
        h.record("mute".into(), before, d.clone());
        // Mute speakers pressed on the interface.
        d.monitor.cut = true;
        let (_, undone) = h.undo(&d).unwrap();
        assert!(!undone.inputs[1].mute);
        assert!(undone.monitor.cut, "the panel's mute stays");
        // An explicit Cut is undone.
        let mut h = History::default();
        let before = undone.clone();
        let mut d = undone.clone();
        apply(&p, &mut d, &Op::Cut { on: false }).unwrap();
        h.record("cut".into(), before, d.clone());
        assert!(h.undo(&d).unwrap().1.monitor.cut, "an explicit Cut is undone");
    }
}
