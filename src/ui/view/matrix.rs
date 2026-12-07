//! The matrix: every send of every mix in one table (spec §8.4).

use super::mixer::*;
use super::*;
use crate::desk::SEND_MAX_DB;
use crate::desk::fmt;
use crate::desk::is_off;
use crate::ui::controls::{Bars, NumKind, Number};
use crate::ui::model::Strip;
use crate::ui::theme::{DARK, MUTE, SOLO, STRIP, UI7, mix_color};
use iced::widget::{Space, button, canvas, column, container, row, scrollable};
use iced::{Alignment, Border, Color, Element, Length};

impl App {
    pub(super) fn matrix_view<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let desk = &d.desk;
        let narrow = self.narrow();
        let n = model::mixes(p);
        let w @ (name_w, sig_w, cell_w, pan_w) = if narrow { (124.0, 0.0, 80.0, 44.0) } else { (165.0, 100.0, 104.0, 72.0) };
        let lead = name_w + sig_w + 70.0;
        let mut head = row![container(theme::t("Input").color(TX2)).width(name_w)].align_y(Alignment::Center);
        if sig_w > 0.0 {
            head = head.push(container(theme::t("Signal").color(TX2)).width(sig_w));
        }
        head = head.push(Space::new().width(70));
        for k in 0..n {
            let on = k == self.editing;
            let c = mix_color(k);
            let title = button(
                row![theme::badge(model::mix_letter(p, k), k, 18.0), theme::t(desk.mixes[k].name.clone()).font(UI6)]
                    .spacing(6)
                    .align_y(Alignment::Center),
            )
            .padding([2, 6])
            .width(cell_w)
            .style(move |_, _| button::Style {
                text_color: TX,
                border: Border { color: if on { c } else { Color::TRANSPARENT }, width: 1.0, radius: 4.0.into() },
                ..Default::default()
            })
            .on_press(Message::Edit(k));
            head = head.push(title).push(container(theme::t("Pan").color(TX2)).center_x(pan_w));
        }
        let head = container(head).padding([0, 10]).height(40).center_y(40);
        let rate = d.clock.as_ref().map(|c| c.rate);
        let mut blocks = column![].spacing(10);
        for g in model::groups(p, desk, rate, false) {
            let mut rows = column![].spacing(1);
            for s in &g.strips {
                rows = rows.push(self.matrix_row(p, d, s, w));
            }
            blocks = blocks.push(container(rows).style(|_| theme::fill(BG, 5.0)));
        }
        // The masters of all mixes, their Solo, and where each is heard.
        let label = |s: &'static str| container(theme::t(s).font(UI6)).width(lead);
        let mut master = row![label("Master")].align_y(Alignment::Center);
        let mut solo = row![label("Solo")].align_y(Alignment::Center);
        let mut heard = row![label("Heard in")].align_y(Alignment::Center);
        for k in 0..n {
            let mm = model::master(p, desk, k);
            let mkey = desk.mixes[k].key.clone();
            let cell: Element<'a, Message> = match mm.db {
                Some(db) => {
                    self.level_cell(Field::Master(k), db, false, Box::new(move |db| Message::Apply(Op::Master { mix: mkey.clone(), db })))
                }
                None => container(theme::t("knob").color(TX3))
                    .center_x(Length::Fill)
                    .center_y(26)
                    .style(|_| theme::framed(None, LINE, 4.0))
                    .into(),
            };
            let levels = self.bus_bars(p, k).iter().map(|b| b.level).collect();
            master = master
                .push(container(keyed(key_of(("mx master", k)), cell)).width(cell_w).height(26))
                .push(container(canvas(Bars { levels, thick: 3.0 }).width(pan_w - 12.0).height(8)).center_x(pan_w));
            let sb: Element<'a, Message> = match mm.solo {
                Some(on) => button(container(theme::t("Solo").font(UI6)).center(Length::Fill))
                    .width(cell_w)
                    .height(24)
                    .padding(0)
                    .style(theme::key(on.then_some((SOLO, DARK))))
                    .on_press(Message::Apply(Op::MixSolo { mix: (!on).then(|| desk.mixes[k].key.clone()) }))
                    .into(),
                None => Space::new().width(cell_w).into(),
            };
            solo = solo.push(sb).push(Space::new().width(pan_w));
            heard = heard.push(container(tally(mm.plays, mix_color(k), 24.0)).center_x(cell_w)).push(Space::new().width(pan_w));
        }
        let line =
            |r: iced::widget::Row<'a, Message>| container(r).padding([0, 10]).height(37).center_y(37).style(|_| theme::fill(STRIP, 0.0));
        let masters = container(column![line(master), line(solo), line(heard)].spacing(1)).style(|_| theme::fill(BG, 5.0));
        let table = column![head, blocks, masters].spacing(10).padding(iced::Padding { top: 6.0, ..Default::default() });
        scrollable(table).height(Length::Fill).into()
    }

    pub(super) fn level_cell<'a>(
        &'a self,
        f: Field,
        db: f32,
        faint: bool,
        on_change: Box<dyn Fn(f32) -> Message + 'a>,
    ) -> Element<'a, Message> {
        if let Some((g, t)) = &self.typing
            && *g == f
        {
            return edit_field(f, t).into();
        }
        let max = if matches!(f, Field::Master(_)) { 0.0 } else { SEND_MAX_DB };
        canvas(Number {
            value: db,
            kind: NumKind::Level { max },
            text: fmt::level,
            unit: None,
            faint,
            on_change,
            on_edit: Some(Message::Field(FieldMsg::Type(f, fmt::edit(db)))),
        })
        .width(Length::Fill)
        .height(26)
        .into()
    }

    pub(super) fn matrix_row<'a>(
        &'a self,
        p: &'a Profile,
        d: &'a DeviceStatus,
        s: &Strip,
        w: (f32, f32, f32, f32),
    ) -> Element<'a, Message> {
        let (name_w, sig_w, cell_w, pan_w) = w;
        let desk = &d.desk;
        let Some(i) = desk.input_idx(&s.input) else { return Space::new().into() };
        let st = &desk.inputs[i];
        let input = s.input.clone();
        let sub = if s.sub == s.name { String::new() } else { s.sub.clone() };
        let mut r = row![container(row![theme::t(s.name.clone()).font(UI6), theme::t(sub).color(TX2)].spacing(6)).width(name_w).clip(true)]
            .align_y(Alignment::Center);
        if sig_w > 0.0 {
            let levels = s.rows.iter().map(|r| self.bar(false, *r).level).collect::<Vec<_>>();
            let h = Bars::height(levels.len(), 3.0);
            r = r.push(container(canvas(Bars { levels, thick: 3.0 }).width(84).height(h)).width(sig_w));
        }
        let mute = button(container(theme::icon(Icon::Mute, if st.mute { Color::WHITE } else { TX2 }, 15.0)).center(Length::Fill))
            .width(28)
            .height(24)
            .padding(0)
            .style(theme::key(st.mute.then_some((MUTE, Color::WHITE))))
            .on_press(Message::Apply(Op::Mute { input: input.clone(), on: !st.mute }));
        let solo = button(container(theme::t("S").font(UI7)).center(Length::Fill))
            .width(28)
            .height(24)
            .padding(0)
            .style(theme::key(st.solo.then_some((SOLO, DARK))))
            .on_press_maybe(
                self.offers(p, desk, &Op::Solo { input: input.clone(), on: !st.solo }).then(|| Message::Solo(input.clone(), st.solo)),
            );
        r = r.push(row![mute, solo].spacing(4).width(70));
        for k in 0..model::mixes(p) {
            let send = st.sends[k];
            let db = if send.on { send.level } else { OFF_DB };
            let (ci, cm) = (input.clone(), desk.mixes[k].key.clone());
            let cell = self.level_cell(
                Field::Send { input: input.clone(), mix: k },
                db,
                st.mute,
                Box::new(move |db| Message::Apply(Op::SendLevel { input: ci.clone(), mix: cm.clone(), db })),
            );
            let pan_field = Field::Pan { input: input.clone(), mix: k };
            let pan: Element<'a, Message> = match &self.typing {
                Some((g, t)) if *g == pan_field => edit_field(pan_field, t).width(pan_w - 8.0).into(),
                _ => button(container(theme::mono(fmt::pan(send.pan)).color(if is_off(db) { TX3 } else { TX2 })).center_x(Length::Fill))
                    .padding([3, 0])
                    .width(pan_w)
                    .style(theme::ghost(TX2, 4.0))
                    .on_press(Message::Field(FieldMsg::Type(pan_field, fmt::pan(send.pan))))
                    .into(),
            };
            r = r.push(container(keyed(key_of((&s.input, k, "cell")), cell)).width(cell_w).height(26)).push(container(pan).center_x(pan_w));
        }
        container(r).padding([0, 10]).height(37).center_y(37).style(|_| theme::fill(STRIP, 0.0)).into()
    }
}
