//! The Matrix view (spec §8.2): inputs × mixes with level and pan as
//! numbers, edited by dragging, the wheel or typing; masters underneath.

use super::*;
use iced::widget::{column, row};

use crate::ui::widgets::{DragValue, Value};

const NAME_W: f32 = 150.0;
const LEVEL_W: f32 = 64.0;
const PAN_W: f32 = 48.0;
const CELL_H: f32 = 24.0;

impl App {
    pub(super) fn matrix_view<'a>(&'a self, p: &'a Profile, d: &'a DeviceStatus) -> Element<'a, Message> {
        let desk = &d.desk;
        let mut head = row![text("Input").size(12).color(DIM).width(NAME_W)].spacing(6);
        for (k, m) in desk.mixes.iter().enumerate() {
            let c = widgets::mix_color(k);
            head = head.push(
                button(text(format!("{}  {}", model::mix_letter(p, k), m.name)).size(12).color(c))
                    .padding([2, 4])
                    .width(LEVEL_W + PAN_W + 2.0)
                    .style(move |_, _| if k == self.editing { pill(false, c, true) } else { flat(c) })
                    .on_press(Message::Edit(k)),
            );
        }
        let mut rows = column![head].spacing(3);
        for g in model::groups(p, desk) {
            rows = rows.push(text(g.name).size(11).color(DIM));
            for s in g.strips {
                rows = rows.push(self.matrix_row(desk, s));
            }
        }
        let mut masters = row![text("Master").size(13).width(NAME_W)].spacing(6).align_y(Alignment::Center);
        for (k, m) in desk.mixes.iter().enumerate() {
            let audible = p.file.buses[k].master.as_ref().is_some_and(|x| x.audible);
            let cell: Element<'a, Message> = if !audible {
                text("knob").size(12).color(DIM).width(LEVEL_W + PAN_W + 2.0).into()
            } else if let Some((ti, tm, t)) = &self.typing
                && ti.is_empty()
                && *tm == k
            {
                typed(t, move |v| Message::Typing(String::new(), k, v), Message::TypeDone, LEVEL_W + PAN_W + 2.0)
            } else {
                canvas(DragValue {
                    value: m.master,
                    kind: Value::Level { max: 0.0 },
                    color: widgets::mix_color(k),
                    faint: false,
                    on_change: Box::new(move |db| Message::Master(k, db)),
                    on_edit: Message::Typing(String::new(), k, edit_text(m.master)),
                })
                .width(LEVEL_W + PAN_W + 2.0)
                .height(CELL_H)
                .into()
            };
            masters = masters.push(cell);
        }
        rows = rows.push(Space::new().height(6)).push(masters);
        container(scrollable(rows.padding([4, 8])).height(Length::Fill)).style(|_| panel_style(PANEL)).into()
    }

    fn matrix_row<'a>(&'a self, desk: &'a Desk, s: model::Strip) -> Element<'a, Message> {
        let i = desk.input_idx(&s.input).unwrap();
        let st = &desk.inputs[i];
        let name = column![
            text(s.name).size(13).color(if st.mute { DIM } else { TEXT }),
            text(if s.stereo { format!("{} · stereo", s.hw) } else { s.hw }).size(10).color(DIM)
        ]
        .width(NAME_W);
        let mut r = row![name].spacing(6).align_y(Alignment::Center);
        for (k, mix) in desk.mixes.iter().enumerate() {
            let send = st.sends[k];
            let c = widgets::mix_color(k);
            let faint = !send.on || st.mute;
            let input = s.input.clone();
            let level: Element<'a, Message> = match &self.typing {
                Some((ti, tm, t)) if *ti == input && *tm == k => {
                    let inp = input.clone();
                    typed(t, move |v| Message::Typing(inp.clone(), k, v), Message::TypeDone, LEVEL_W)
                }
                _ => {
                    let inp = input.clone();
                    canvas(DragValue {
                        // A closed send reads −∞, as on the strips; moving it opens it.
                        value: if send.on { send.level } else { OFF_DB },
                        kind: Value::Level { max: crate::desk::SEND_MAX_DB },
                        color: c,
                        faint,
                        on_change: Box::new(move |db| Message::Fader(inp.clone(), k, db)),
                        on_edit: Message::Typing(input.clone(), k, edit_text(if send.on { send.level } else { OFF_DB })),
                    })
                    .width(LEVEL_W)
                    .height(CELL_H)
                    .into()
                }
            };
            let pan: Element<'a, Message> = match &self.typing_pan {
                Some((ti, tm, t)) if *ti == input && *tm == k => {
                    let inp = input.clone();
                    typed(t, move |v| Message::PanTyping(inp.clone(), k, v), Message::PanDone, PAN_W)
                }
                _ => {
                    let (inp, mk) = (input.clone(), mix.key.clone());
                    canvas(DragValue {
                        value: send.pan,
                        kind: Value::Pan,
                        color: c,
                        faint,
                        on_change: Box::new(move |pan| Message::Apply(Op::SendPan { input: inp.clone(), mix: mk.clone(), pan })),
                        on_edit: Message::PanTyping(input.clone(), k, fmt_pan(send.pan)),
                    })
                    .width(PAN_W)
                    .height(CELL_H)
                    .into()
                }
            };
            r = r.push(row![level, pan].spacing(2));
        }
        r.into()
    }
}

/// A level as the text box starts it: ASCII, so it can be edited.
pub(super) fn edit_text(db: f32) -> String {
    fmt_level(db).replace('−', "-").replace('∞', "inf")
}

fn typed<'a>(t: &str, on_input: impl Fn(String) -> Message + 'a, done: Message, w: f32) -> Element<'a, Message> {
    text_input("", t).id(EDIT_FIELD).on_input(on_input).on_submit(done).width(w).size(12).padding(3).into()
}
