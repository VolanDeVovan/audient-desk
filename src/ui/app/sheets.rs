//! What covers the mixer: the first run (spec §8.8), the error states of
//! §8.9, the preset menu and Save as.

use super::*;
use iced::widget::{checkbox, column, radio, row};

use crate::access::Standing;
use crate::desk::firstrun::{self, Connected, HearSelf};
use crate::profile::{InputKind, OutKind};

/// The first-run answers while the user gives them.
#[derive(Debug, Clone)]
pub struct Wizard {
    pub step: u8,
    pub speakers: bool,
    pub second_speakers: bool,
    pub headphones: bool,
    /// Analogue inputs: key, ticked, name.
    pub mics: Vec<(String, bool, String)>,
    /// `None` until the user picks; the suggestion stands in.
    pub hear: Option<HearSelf>,
}

#[derive(Debug, Clone)]
pub enum WizardMsg {
    Step(u8),
    Speakers(bool),
    SecondSpeakers(bool),
    Headphones(bool),
    Mic(usize, bool),
    MicName(usize, String),
    Hear(HearSelf),
    Write,
}

impl Wizard {
    pub fn new(p: &Profile) -> Wizard {
        let mics =
            p.file.inputs.iter().filter(|i| i.kind == InputKind::Analogue).map(|i| (i.key.clone(), false, i.label.clone())).collect();
        Wizard { step: 1, speakers: true, second_speakers: false, headphones: true, mics, hear: None }
    }

    pub fn connected(&self) -> Connected {
        Connected {
            speakers: self.speakers,
            second_speakers: self.second_speakers,
            headphones: self.headphones,
            mics: self.mics.iter().filter(|m| m.1).map(|m| (m.0.clone(), m.2.trim().to_string())).collect(),
        }
    }

    pub fn hear(&self) -> HearSelf {
        self.hear.unwrap_or_else(|| firstrun::suggest(&self.connected()))
    }
}

/// What the card gets, line by line, for the last step.
pub fn summary(p: &Profile, d: &Desk) -> Vec<String> {
    let mut v = Vec::new();
    for o in d.outputs.iter().filter(|o| o.visible) {
        let Some(def) = p.output(&o.key) else { continue };
        let what = match &o.source {
            OutSource::Mix(m) => d.mix_name(m),
            OutSource::Direct(pair) => d.pair(pair).map(|x| x.name.clone()).unwrap_or_default(),
            OutSource::Split(a, b) => format!("{} and {}", d.mix_name(a), d.mix_name(b)),
        };
        v.push(format!("{} play {what}", def.label));
    }
    for (k, i) in p.file.inputs.iter().enumerate().filter(|(_, i)| i.kind == InputKind::Analogue) {
        let st = &d.inputs[k];
        if !st.visible {
            continue;
        }
        let mixes: Vec<String> = st.sends.iter().zip(&d.mixes).filter(|(s, _)| s.on).map(|(_, m)| m.name.clone()).collect();
        let into = if mixes.is_empty() { "no mix; applications record it".to_string() } else { mixes.join(" and ") };
        v.push(format!("{} ({}) goes into {into}", st.name, i.label));
    }
    v.push("Volume stays where the knob is".into());
    v
}

fn primary(label: &str, msg: Option<Message>) -> button::Button<'_, Message> {
    button(text(label).size(13)).padding([6, 14]).on_press_maybe(msg)
}

fn wide_card<'a>(content: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
    container(content.spacing(14)).max_width(600).padding(24).style(|_| panel_style(PANEL)).into()
}

impl App {
    pub(super) fn wizard_sheet<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus, w: &'a Wizard) -> Element<'a, Message> {
        let nav = |back: Option<u8>, next: Message, label: &'a str| {
            row![
                primary("Back", back.map(|s| Message::Wizard(WizardMsg::Step(s)))),
                Space::new().width(Length::Fill),
                primary(label, Some(next))
            ]
        };
        let steps = text(format!("Step {} of 4", w.step)).size(12).color(DIM);
        match w.step {
            1 => wide_card(column![
                steps,
                text(format!("{} found", p.file.device.name)).size(20),
                text(format!("Firmware {}. audient-desk writes nothing to it until you finish these steps.", d.firmware)).color(DIM),
                nav(None, Message::Wizard(WizardMsg::Step(2)), "Next"),
            ]),
            2 => {
                let mut mics = column![].spacing(6);
                for (k, (_, on, name)) in w.mics.iter().enumerate() {
                    let label =
                        p.file.inputs.iter().filter(|i| i.kind == InputKind::Analogue).nth(k).map(|i| i.label.clone()).unwrap_or_default();
                    let mut r = row![checkbox(*on).label(label).on_toggle(move |v| Message::Wizard(WizardMsg::Mic(k, v))).width(120)]
                        .spacing(10)
                        .align_y(Alignment::Center);
                    if *on {
                        r = r.push(
                            text_input("Name", name).on_input(move |t| Message::Wizard(WizardMsg::MicName(k, t))).size(13).width(220),
                        );
                    }
                    mics = mics.push(r);
                }
                let has_alt = p.output("alt").is_some();
                let has_phones = p.file.outputs.iter().any(|o| o.kind == OutKind::Phones);
                let mut outs =
                    column![checkbox(w.speakers).label("Speakers").on_toggle(|v| Message::Wizard(WizardMsg::Speakers(v)))].spacing(6);
                if has_alt {
                    outs = outs.push(
                        checkbox(w.second_speakers).label("Second speakers").on_toggle(|v| Message::Wizard(WizardMsg::SecondSpeakers(v))),
                    );
                }
                if has_phones {
                    outs = outs.push(checkbox(w.headphones).label("Headphones").on_toggle(|v| Message::Wizard(WizardMsg::Headphones(v))));
                }
                wide_card(column![
                    steps,
                    text("What is connected?").size(20),
                    text("Only what you tick shows in the mixer; the rest stays in the model.").color(DIM),
                    outs,
                    text("Microphones").size(14),
                    mics,
                    nav(Some(1), Message::Wizard(WizardMsg::Step(3)), "Next"),
                ])
            }
            3 => {
                let hear = w.hear();
                let opt = |h: HearSelf, title: &'a str, what: &'a str| {
                    column![radio(title, h, Some(hear), |v| Message::Wizard(WizardMsg::Hear(v))).size(16), text(what).size(12).color(DIM)]
                        .spacing(2)
                };
                wide_card(column![
                    steps,
                    text("How do you want to hear yourself?").size(20),
                    opt(
                        HearSelf::OwnMix,
                        "Own mix in headphones",
                        "Headphones play Mix A: the computer and your mic. The mic stays out of the speakers."
                    ),
                    opt(HearSelf::MicEverywhere, "Mic everywhere", "Your mic is in Main mix, so it is in the speakers and the headphones."),
                    opt(HearSelf::OnlyComputer, "Only the computer", "Your mic is not in Main mix; applications still record it."),
                    nav(Some(2), Message::Wizard(WizardMsg::Step(4)), "Next"),
                ])
            }
            _ => {
                let desk = firstrun::desk(p, &w.connected(), w.hear());
                let mut lines = column![].spacing(4);
                for l in summary(p, &desk) {
                    lines = lines.push(text(format!("· {l}")).size(13));
                }
                wide_card(column![
                    steps,
                    text("Ready").size(20),
                    lines,
                    nav(Some(3), Message::Wizard(WizardMsg::Write), "Write and open the mixer")
                ])
            }
        }
    }

    /// The error state that covers the window, if any (spec §8.9). The
    /// changed-outside bar sits in the status bar instead.
    pub(super) fn problem_sheet<'a>(&'a self, d: &'a DeviceStatus) -> Option<Element<'a, Message>> {
        if let CardState::Halted { .. } = &d.state {
            return Some(card(column![
                text("Interface stopped responding").size(18),
                text("Replug its USB cable. audient-desk sends nothing to it until then.").color(DIM),
            ]));
        }
        if self.meters_only {
            return None;
        }
        let (title, what, action) = match &d.standing {
            Standing::Ok => return None,
            Standing::UnknownModel | Standing::ProfileNotVerified => (
                "Profile not verified".to_string(),
                "audient-desk has not checked its codes on this interface, so it writes nothing. Meters work.".to_string(),
                primary("Show meters only", Some(Message::MetersOnly)),
            ),
            Standing::ProfileMismatch { problems } => (
                "Profile does not match the device".to_string(),
                format!("{} audient-desk writes nothing to it. Meters work.", problems.join("; ")),
                primary("Show meters only", Some(Message::MetersOnly)),
            ),
            Standing::FirmwareUntested { version } => (
                "Update the firmware to use the mixer".to_string(),
                format!("Firmware {version} is not tested with audient-desk, so it writes nothing to the interface."),
                primary("Update", Some(Message::GoUpdate)),
            ),
        };
        Some(card(column![text(title).size(18), text(what).color(DIM), action]))
    }

    pub(super) fn older_sheet(&self) -> Option<Element<'_, Message>> {
        let v = self.older.as_ref()?;
        Some(card(column![
            text("Driver is older than this window").size(18),
            text(format!("The driver runs version {v}; this window is {}.", env!("CARGO_PKG_VERSION"))).color(DIM),
            primary("Restart driver", Some(Message::RestartDriver)),
        ]))
    }

    pub(super) fn wizard_update(&mut self, m: WizardMsg) -> Task<Message> {
        let Some(w) = &mut self.wizard else { return Task::none() };
        match m {
            WizardMsg::Step(s) => w.step = s,
            WizardMsg::Speakers(v) => w.speakers = v,
            WizardMsg::SecondSpeakers(v) => w.second_speakers = v,
            WizardMsg::Headphones(v) => w.headphones = v,
            WizardMsg::Mic(k, v) => {
                if let Some(m) = w.mics.get_mut(k) {
                    m.1 = v;
                }
            }
            WizardMsg::MicName(k, t) => {
                if let Some(m) = w.mics.get_mut(k) {
                    m.2 = t;
                }
            }
            WizardMsg::Hear(h) => w.hear = Some(h),
            WizardMsg::Write => {
                let Some(p) = &self.profile else { return Task::none() };
                let desk = firstrun::desk(p, &w.connected(), w.hear());
                return self.send(Req::FirstRun { device: self.dev(), desk });
            }
        }
        Task::none()
    }

    pub(super) fn preset_menu<'a>(&'a self, d: &'a DeviceStatus) -> Element<'a, Message> {
        let item = |label: String, msg: Option<Message>| {
            button(text(label).size(13)).width(Length::Fill).padding([5, 10]).on_press_maybe(msg).style(|_, st| button::Style {
                background: matches!(st, button::Status::Hovered).then_some(Background::Color(LINE)),
                text_color: if st == button::Status::Disabled { DIM } else { TEXT },
                ..Default::default()
            })
        };
        let mut c = column![].spacing(0).width(240);
        for pr in &self.presets {
            let mark = if d.preset.as_deref() == Some(pr.name.as_str()) { "● " } else { "   " };
            c = c.push(item(format!("{mark}{}", pr.name), Some(Message::PresetLoad(pr.name.clone(), false))));
        }
        let own = d.preset.as_ref().filter(|n| !crate::desk::preset::BUILTIN.contains(&n.as_str()));
        c = c
            .push(container(Space::new().height(1)).width(Length::Fill).style(|_| bg(LINE)))
            .push(item("Save".into(), own.map(|_| Message::PresetSave)))
            .push(item("Save as…".into(), Some(Message::SaveAsOpen(true))))
            .push(item("Revert changes    Ctrl+R".into(), (d.preset.is_some() && d.preset_changed).then_some(Message::PresetRevert)))
            .push(item("Manage presets…".into(), Some(Message::Tab(Tab::Device))));
        container(c)
            .padding(4)
            .style(|_| container::Style {
                background: Some(Background::Color(PANEL)),
                border: Border { color: LINE, width: 1.0, radius: 4.0.into() },
                ..Default::default()
            })
            .into()
    }

    pub(super) fn save_as_sheet(&self) -> Element<'_, Message> {
        let name = self.save_as.trim();
        card(column![
            text("Save preset as").size(18),
            text_input("Name", &self.save_as).on_input(Message::SaveAsName).on_submit(Message::PresetSaveAs).size(14),
            row![
                button(text("Cancel")).on_press(Message::SaveAsOpen(false)),
                button(text("Save")).on_press_maybe((!name.is_empty()).then_some(Message::PresetSaveAs))
            ]
            .spacing(8),
        ])
    }
}
