//! The first run's answers and its write.

use iced::Task;

use super::*;

impl App {
    pub(super) fn wizard_update(&mut self, m: WizardMsg) -> Task<Message> {
        let Some(w) = &mut self.wizard else { return Task::none() };
        match m {
            WizardMsg::Step(s) => w.step = s,
            WizardMsg::Speakers(v) => w.speakers = v,
            WizardMsg::SecondSpeakers(v) => w.second_speakers = v,
            WizardMsg::Headphones(v) => w.headphones = v,
            WizardMsg::Mic(k, v) => {
                if let Some(m) = w.mics.get_mut(k) {
                    m.connected = v;
                }
            }
            WizardMsg::MicName(k, t) => {
                if let Some(m) = w.mics.get_mut(k) {
                    // A row that is off shows an empty field: a name typed
                    // there says the microphone is connected.
                    m.connected = true;
                    m.name = t;
                }
            }
            WizardMsg::Hear(h) => w.hear = Some(h),
            WizardMsg::Write => {
                let Some(p) = &self.profile else { return Task::none() };
                let desk = firstrun::desk(p, &w.connected(), w.hear());
                return self.send(Req::FirstRun { desk });
            }
        }
        Task::none()
    }
}
