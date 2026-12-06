//! Undo and redo (spec §5.5): per daemon session, shared by every client.
//! One gesture is one record. Volume belongs to the knob and is never
//! taken back by an undo.

use super::Desk;

const LIMIT: usize = 200;

#[derive(Debug, Clone, Default)]
pub struct History {
    undo: Vec<(String, Desk)>,
    redo: Vec<(String, Desk)>,
}

impl History {
    /// Remember the desk as it was before the change named `what`.
    pub fn record(&mut self, what: String, before: Desk) {
        if self.undo.len() == LIMIT {
            self.undo.remove(0);
        }
        self.undo.push((what, before));
        self.redo.clear();
    }

    pub fn can_undo(&self) -> Option<&str> {
        self.undo.last().map(|(w, _)| w.as_str())
    }

    pub fn can_redo(&self) -> Option<&str> {
        self.redo.last().map(|(w, _)| w.as_str())
    }

    pub fn undo(&mut self, current: &Desk) -> Option<(String, Desk)> {
        let (what, mut d) = self.undo.pop()?;
        keep_volume(&mut d, current);
        self.redo.push((what.clone(), current.clone()));
        Some((what, d))
    }

    pub fn redo(&mut self, current: &Desk) -> Option<(String, Desk)> {
        let (what, mut d) = self.redo.pop()?;
        keep_volume(&mut d, current);
        self.undo.push((what.clone(), current.clone()));
        Some((what, d))
    }
}

fn keep_volume(d: &mut Desk, current: &Desk) {
    d.monitor.level = current.monitor.level;
    d.monitor.level_origin = current.monitor.level_origin;
    d.monitor.phones = current.monitor.phones;
    d.monitor.phones_origin = current.monitor.phones_origin;
    d.monitor.knob_last = current.monitor.knob_last.clone();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::ops::{Op, apply};
    use crate::profile::by_model;

    #[test]
    fn undo_and_redo_one_gesture_at_a_time_keeping_volume() {
        let p = by_model("id14mk2").unwrap();
        let mut h = History::default();
        let mut d = Desk::factory(&p);
        let op = Op::SendLevel { input: "mic1".into(), mix: "a".into(), db: -6.0 };
        let before = d.clone();
        apply(&p, &mut d, &op).unwrap();
        h.record(op.describe(), before.clone());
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
        h.record("x".into(), redone.clone());
        assert!(h.can_redo().is_none());
    }
}
