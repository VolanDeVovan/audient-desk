//! Keys that work outside text fields (spec §8.6).

use iced::{Task, keyboard};

use super::message::{Menu, Message, PresetMsg};
use super::model;
use super::state::App;
use crate::desk::ops::Op;

/// Keys that work outside text fields (spec §8.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    Undo,
    Redo,
    Revert,
    Save,
    Presets,
    Close,
    EditMix(usize),
    Dim,
    Mono,
    Cut,
    Alt,
    /// Escape: a value being typed or an open menu is dropped.
    Cancel,
}

/// Window events the app follows: keys outside text fields, modifiers for
/// Ctrl+click, the width.
pub(super) fn events(e: iced::Event, status: iced::event::Status, _: iced::window::Id) -> Option<Message> {
    use iced::keyboard::Event as K;
    match e {
        iced::Event::Keyboard(K::ModifiersChanged(m)) => Some(Message::Mods(m)),
        iced::Event::Window(iced::window::Event::Resized(s)) => Some(Message::Width(s.width)),
        // A held key would toggle Mute speakers at the repeat rate.
        iced::Event::Keyboard(K::KeyPressed { key, physical_key, modifiers: m, repeat: false, .. }) => {
            // The field takes Escape too; it still cancels the typing.
            if key == keyboard::Key::Named(keyboard::key::Named::Escape) {
                return Some(Message::Key(Hotkey::Cancel));
            }
            if status == iced::event::Status::Captured {
                return None;
            }
            // By the key's place, not its letter: Ctrl+Z is Ctrl+Я on a
            // Russian layout and must still undo.
            let c = key.to_latin(physical_key)?.to_ascii_lowercase();
            let k = match (m.control(), m.shift(), m.alt(), c) {
                (true, false, false, 'z') => Hotkey::Undo,
                (true, true, false, 'z') | (true, false, false, 'y') => Hotkey::Redo,
                (true, false, false, 'r') => Hotkey::Revert,
                (true, false, false, 's') => Hotkey::Save,
                (true, false, false, 'o') => Hotkey::Presets,
                (true, false, false, 'w' | 'q') => Hotkey::Close,
                (true, false, false, 'm') => Hotkey::Cut,
                (true, false, false, 'a') => Hotkey::Alt,
                (false, false, false, 'd') => Hotkey::Dim,
                (false, false, false, 'm') => Hotkey::Mono,
                (false, false, false, '1') => Hotkey::EditMix(0),
                (false, false, false, '2') => Hotkey::EditMix(1),
                (false, false, false, '3') => Hotkey::EditMix(2),
                _ => return None,
            };
            Some(Message::Key(k))
        }
        _ => None,
    }
}

impl App {
    pub(super) fn hotkey(&mut self, k: Hotkey) -> Task<Message> {
        if k == Hotkey::Cancel {
            self.typing = None;
            self.menu = None;
            return Task::none();
        }
        if k == Hotkey::Close {
            return iced::window::latest().and_then(iced::window::close);
        }
        // Nothing reaches the mixer under a sheet or the first run.
        if self.covered() || self.first_run_shown() {
            return Task::none();
        }
        // A field being typed in takes the keys without Ctrl.
        // Undo and Mute speakers too: a field's Ctrl+Z is not the mixer's.
        if self.typing.is_some() && matches!(k, Hotkey::Dim | Hotkey::Mono | Hotkey::EditMix(_) | Hotkey::Undo | Hotkey::Redo | Hotkey::Cut)
        {
            return Task::none();
        }
        let Some(d) = self.device() else { return Task::none() };
        let m = d.desk.monitor.clone();
        let mixes = d.desk.mixes.len();
        let own = d.preset.as_ref().is_some_and(|n| !crate::desk::preset::BUILTIN.contains(&n.as_str()));
        match k {
            Hotkey::Cancel | Hotkey::Close => Task::none(),
            Hotkey::Undo => self.update(Message::Undo),
            Hotkey::Redo => self.update(Message::Redo),
            Hotkey::Revert => self.update(Message::Preset(PresetMsg::Revert)),
            Hotkey::Save if own => self.update(Message::Preset(PresetMsg::Save)),
            Hotkey::Save => self.update(Message::Preset(PresetMsg::SaveAs(Some(String::new())))),
            Hotkey::Presets => self.update(Message::Menu(Some(Menu::Preset))),
            Hotkey::EditMix(i) if i < mixes => self.update(Message::Edit(i)),
            Hotkey::EditMix(_) => Task::none(),
            // While Talk is on, Quieter is Talk's (protocol §9).
            Hotkey::Dim if m.talkback => Task::none(),
            Hotkey::Dim => self.apply_offered(Op::Dim { on: !m.dim }),
            Hotkey::Mono => self.apply_offered(Op::Listen { mode: model::listen_toggle(m.listen) }),
            Hotkey::Cut => self.apply_offered(Op::Cut { on: !m.cut }),
            Hotkey::Alt => self.apply_offered(Op::Alt { on: !m.alt }),
        }
    }

    /// A key does what its control does, and nothing where the window
    /// does not offer the control.
    fn apply_offered(&mut self, op: Op) -> Task<Message> {
        let offered = match (&self.profile, self.device()) {
            (Some(p), Some(d)) => self.offers(p, &d.desk, &op),
            _ => false,
        };
        if offered { self.apply(op) } else { Task::none() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_by_their_place_and_skip_what_a_control_took() {
        use iced::keyboard::key::{Code, Physical};
        let press = |c: char, code: Code, m: keyboard::Modifiers| {
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Character(c.to_string().into()),
                modified_key: keyboard::Key::Character(c.to_string().into()),
                physical_key: Physical::Code(code),
                location: keyboard::Location::Standard,
                modifiers: m,
                text: None,
                repeat: false,
            })
        };
        let id = iced::window::Id::unique();
        let ignored = iced::event::Status::Ignored;
        let k = |e| match events(e, ignored, id) {
            Some(Message::Key(k)) => Some(k),
            _ => None,
        };
        assert_eq!(k(press('я', Code::KeyZ, keyboard::Modifiers::CTRL)), Some(Hotkey::Undo));
        assert_eq!(k(press('m', Code::KeyM, keyboard::Modifiers::empty())), Some(Hotkey::Mono));
        assert_eq!(k(press('o', Code::KeyO, keyboard::Modifiers::CTRL)), Some(Hotkey::Presets));
        assert_eq!(k(press('w', Code::KeyW, keyboard::Modifiers::CTRL)), Some(Hotkey::Close));
        assert!(events(press('d', Code::KeyD, keyboard::Modifiers::empty()), iced::event::Status::Captured, id).is_none());
    }
}
