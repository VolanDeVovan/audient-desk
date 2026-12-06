//! The Inputs page (spec §8.4): names (they are the PipeWire node names
//! too), pairing, sum to mono, polarity, boost, meters, and who plays or
//! records through each input.

use super::*;
use iced::widget::{column, row};

use crate::desk::Optical;
use crate::ipc::PipeWireStatus;
use crate::profile::{Cap, InputKind};

const NAME_W: f32 = 180.0;

impl App {
    pub(super) fn inputs_page<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let desk = &d.desk;
        let rate = d.clock.as_ref().map(|c| c.rate);
        let mut page = column![].spacing(14);
        for (kind, title) in
            [(InputKind::Analogue, "Mic inputs"), (InputKind::Digital, "Digital inputs"), (InputKind::Daw, "From the computer")]
        {
            let mut head = row![text(title).size(14)].spacing(10).align_y(Alignment::Center);
            if kind == InputKind::Digital {
                let mode = match desk.optical {
                    Optical::Adat => "ADAT",
                    Optical::Spdif => "S/PDIF",
                };
                // A valid optical clock means a signal on the input.
                let signal = d.clock.as_ref().is_some_and(|c| c.source.starts_with("Optical") && c.locked);
                head = head.push(text(format!("Optical · {mode}")).size(12).color(DIM));
                head = head.push(text(if signal { "signal" } else { "no clock from the input" }).size(12).color(DIM));
            }
            let mut rows = column![head].spacing(4);
            let mut seen_pairs = Vec::new();
            for def in p.file.inputs.iter().filter(|i| i.kind == kind) {
                let pair = def.pair.as_ref().and_then(|k| p.file.pairs.iter().find(|x| &x.key == k));
                let pst = pair.and_then(|x| desk.pair(&x.key));
                if let (Some(pd), Some(ps)) = (pair, pst)
                    && ps.stereo
                {
                    if seen_pairs.contains(&pd.key) {
                        continue;
                    }
                    seen_pairs.push(pd.key.clone());
                }
                rows = rows.push(self.input_row(p, d, def, rate));
            }
            page = page.push(container(rows).padding(10).width(Length::Fill).style(|_| panel_style(PANEL)));
        }
        scrollable(page.padding(10)).height(Length::Fill).width(Length::Fill).into()
    }

    fn input_row<'a>(
        &'a self,
        p: &'a Profile,
        d: &'a DeviceStatus,
        def: &'a crate::profile::Input,
        rate: Option<u32>,
    ) -> Element<'a, Message> {
        let desk = &d.desk;
        let i = desk.input_idx(&def.key).unwrap();
        let st = &desk.inputs[i];
        let pair_def = def.pair.as_ref().and_then(|k| p.file.pairs.iter().find(|x| &x.key == k));
        let pair = pair_def.and_then(|x| desk.pair(&x.key));
        let stereo = pair.is_some_and(|x| x.stereo);
        // A linked pair is one row named by the pair; otherwise the input.
        let (key, is_pair, name, hw) = match (pair_def, pair) {
            (Some(pd), Some(ps)) if stereo => (pd.key.clone(), true, ps.name.clone(), pd.label.clone()),
            _ => (def.key.clone(), false, st.name.clone(), def.label.clone()),
        };
        let name_cell: Element<'a, Message> = match &self.renaming {
            Some((k, t)) if *k == key => text_input("", t)
                .id(EDIT_FIELD)
                .on_input({
                    let key = key.clone();
                    move |v| Message::Rename(key.clone(), is_pair, v)
                })
                .on_submit(Message::RenameDone(is_pair))
                .size(13)
                .width(NAME_W)
                .into(),
            _ => button(column![text(name.clone()).size(13), text(hw).size(10).color(DIM)])
                .padding([2, 4])
                .width(NAME_W)
                .style(|_, _| flat(TEXT))
                .on_press(Message::Rename(key.clone(), is_pair, name.clone()))
                .into(),
        };
        let mut r = row![name_cell].spacing(10).align_y(Alignment::Center);
        // Above the input's highest rate the channel carries nothing (SMUX).
        if let (Some(max), Some(rate)) = (def.max_rate, rate)
            && rate > max
        {
            return r.push(text(format!("not available at {} kHz", rate / 1000)).size(12).color(DIM)).into();
        }
        match (pair_def, pair) {
            (Some(pd), Some(ps)) => {
                r = r.push(
                    row![
                        toggle_btn("1 channel", !ps.stereo, TEXT, Message::Apply(Op::Stereo { pair: pd.key.clone(), on: false })).width(80),
                        toggle_btn("Stereo pair", ps.stereo, TEXT, Message::Apply(Op::Stereo { pair: pd.key.clone(), on: true })).width(90),
                    ]
                    .spacing(2),
                );
                r = r.push(
                    toggle_btn(
                        "Sum to mono",
                        ps.sum_to_mono,
                        widgets::AMBER,
                        Message::Apply(Op::SumToMono { pair: pd.key.clone(), on: !ps.sum_to_mono }),
                    )
                    .width(100),
                );
            }
            _ => r = r.push(text("1 channel").size(12).color(DIM).width(174)).push(Space::new().width(100)),
        }
        if def.caps.polarity.get().unwrap_or(false) && self.offers(p, desk, &Op::Polarity { input: def.key.clone(), on: !st.polarity }) {
            r = r.push(
                toggle_btn(
                    "Ø Polarity",
                    st.polarity,
                    widgets::AMBER,
                    Message::Apply(Op::Polarity { input: def.key.clone(), on: !st.polarity }),
                )
                .width(90),
            );
        }
        if def.caps.boost {
            r = r.push(
                toggle_btn("+10 dB", st.boost, widgets::AMBER, Message::Apply(Op::Boost { input: def.key.clone(), on: !st.boost }))
                    .width(70),
            );
        }
        // Panel switches the app cannot set: say where they are.
        let mut hardware = Vec::new();
        if def.caps.phantom == Cap::Hardware {
            hardware.push("48V");
        }
        if def.caps.pad == Cap::Hardware {
            hardware.push("pad");
        }
        if def.caps.hpf == Cap::Hardware {
            hardware.push("HPF");
        }
        if !hardware.is_empty() {
            r = r.push(text(format!("{} on the interface", hardware.join(", "))).size(11).color(DIM));
        }
        let rows: Vec<usize> = if stereo {
            pair_def.map(|pd| pd.inputs.iter().filter_map(|k| p.input(k)).map(|x| usize::from(x.row)).collect()).unwrap_or_default()
        } else {
            vec![usize::from(def.row)]
        };
        r = r.push(Space::new().width(Length::Fill)).push(self.mini_meter(&rows));
        r = r.push(text(apps(d.pipewire.as_ref(), &key)).size(11).color(DIM).width(200));
        r.into()
    }

    /// Horizontal bars for the Inputs table.
    fn mini_meter(&self, rows: &[usize]) -> Element<'_, Message> {
        let bars = self.meter(rows, false);
        let mut c = column![].spacing(2).width(90);
        for b in bars {
            let frac = model::fader_pos(b.level).clamp(0.0, 1.0);
            let color = if b.level > -0.5 {
                widgets::RED
            } else if b.level > -9.0 {
                widgets::AMBER
            } else {
                widgets::GREEN
            };
            c = c.push(iced::widget::progress_bar(0.0..=1.0, frac).length(90).girth(4).style(move |_| iced::widget::progress_bar::Style {
                background: Background::Color(LINE),
                bar: Background::Color(color),
                border: Border::default(),
            }));
        }
        c.into()
    }
}

/// Who plays into or records from the node of this input or pair.
fn apps(pw: Option<&PipeWireStatus>, key: &str) -> String {
    let Some(pw) = pw else { return String::new() };
    let name = format!("{}{key}", crate::pwnodes::PREFIX);
    match pw.nodes.iter().find(|n| n.name == name) {
        Some(n) if !n.apps.is_empty() => n.apps.join(", "),
        Some(n) if n.running.is_some() => "nothing playing".into(),
        Some(_) => "no PipeWire node".into(),
        None => String::new(),
    }
}
