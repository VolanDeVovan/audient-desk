//! A value or a name being typed.

use crate::desk::fmt;
use iced::Task;

use super::*;

impl App {
    /// Typing into the one open field.
    pub(super) fn field_update(&mut self, m: FieldMsg) -> Task<Message> {
        match m {
            FieldMsg::Type(f, t) => {
                let opened = self.typing.as_ref().is_none_or(|(g, _)| *g != f);
                if opened {
                    let left = self.leave_field();
                    // A name is typed into a field that is always there and
                    // has the focus already; focusing it again would move
                    // the caret to the end.
                    let focus = if matches!(f, Field::Rename { .. }) { Task::none() } else { focus_edit() };
                    self.typing = Some((f, t));
                    return Task::batch([left, focus]);
                }
                self.typing = Some((f, t));
            }
            FieldMsg::Done => return self.typed(),
        }
        Task::none()
    }

    /// The field typed in is left without Enter: a name is kept, as a name
    /// field does elsewhere; a half-typed number is dropped, since applying
    /// it could jump a level the user never confirmed.
    pub(super) fn leave_field(&mut self) -> Task<Message> {
        if matches!(self.typing, Some((Field::Rename { .. }, _))) {
            return self.typed();
        }
        self.typing = None;
        Task::none()
    }

    pub(super) fn typed(&mut self) -> Task<Message> {
        let Some((f, t)) = self.typing.take() else { return Task::none() };
        let level = || fmt::parse_level(&t);
        let bad = |what: &str| Some((format!("{t}: {what}"), Instant::now()));
        match f {
            Field::Send { input, mix } => match level() {
                Some(db) => return self.apply(Op::SendLevel { input, mix: self.mix_key(mix), db }),
                None => self.error = bad("type a level such as -6 or -inf"),
            },
            Field::Master(mix) => match level() {
                Some(db) => return self.apply(Op::Master { mix: self.mix_key(mix), db }),
                None => self.error = bad("type a level such as -6 or -inf"),
            },
            Field::Pan { input, mix } => match fmt::parse_pan(&t) {
                Some(pan) => return self.apply(Op::SendPan { input, mix: self.mix_key(mix), pan }),
                None => self.error = bad("pan is L100 … C … R100"),
            },
            Field::Rename { key, pair } => {
                let name = t.trim().to_string();
                if !name.is_empty() {
                    return self.apply(if pair { Op::RenamePair { pair: key, name } } else { Op::RenameInput { input: key, name } });
                }
            }
        }
        Task::none()
    }
}

/// The one field opened for typing a value or a name; it gets the focus.
pub(in crate::ui) const EDIT_FIELD: &str = "edit-field";

pub(super) fn focus_edit() -> Task<Message> {
    iced::widget::operation::focus(EDIT_FIELD)
}
