//! The header: the interface, the pages, the preset, undo and redo.

use iced_aw::DropDown;
use iced_aw::drop_down::Alignment as Drop;

use super::*;

impl App {
    pub(super) fn header(&self) -> Element<'_, Message> {
        let d = self.device();
        let name = d.map(|d| d.name.clone()).unwrap_or_else(|| "No interface".into());
        let dev = container(row![theme::logo(18.0), text(name).font(UI6).size(14)].spacing(8).align_y(Alignment::Center)).padding([6, 8]);
        let tab = |t: Page, label: &'static str| {
            let on = self.page == t;
            let line = container(Space::new())
                .height(2)
                .width(Length::Fill)
                .style(move |_| theme::fill(if on { TX } else { Color::TRANSPARENT }, 1.0));
            // The underline is as wide as the label: a stack takes the size
            // of its first layer.
            button(iced::widget::stack![
                container(text(label).font(UI5).size(14).color(if on { TX } else { TX2 })).height(40).center_y(40),
                container(line).height(40).align_bottom(40),
            ])
            .padding([0, 2])
            .style(theme::ghost(TX, 0.0))
            .on_press(Message::Page(t))
        };
        let tabs = row![tab(Page::Mixer, "Mixer"), tab(Page::Inputs, "Inputs"), tab(Page::Device, "Device")].spacing(22);
        let mut bar = row![dev, Space::new().width(22), tabs, Space::new().width(Length::Fill)].align_y(Alignment::Center);
        if let Some(d) = d {
            let n = d.preset.clone().unwrap_or_else(|| "None".into());
            let mut r = row![text("Preset").color(TX3), text(n).color(TX)].spacing(6).align_y(Alignment::Center);
            if d.preset_changed {
                r = r.push(container(Space::new()).width(6).height(6).style(|_| theme::fill(TX2, 3.0)));
            }
            let pbtn = button(r.push(theme::icon(Icon::Chevron, TX2, 14.0)))
                .padding([0, 10])
                .height(28)
                .style(theme::ghost(TX, 5.0))
                .on_press(Message::Menu(Some(Menu::Preset)));
            bar = bar.push(
                DropDown::new(pbtn, self.preset_menu(d), self.menu == Some(Menu::Preset))
                    .width(250)
                    .alignment(Drop::Bottom)
                    .on_dismiss(Message::Menu(None)),
            );
            bar = bar.push(Space::new().width(10)).push(theme::vline(LINE, 20.0)).push(Space::new().width(10));
            let ur = |i: Icon, msg: Option<Message>| {
                button(theme::icon(i, if msg.is_some() { TX2 } else { theme::NA }, 18.0))
                    .padding(5)
                    .width(28)
                    .height(28)
                    .style(theme::ghost(TX, 5.0))
                    .on_press_maybe(msg)
            };
            bar = bar
                .push(ur(Icon::Undo, d.undo.as_ref().map(|_| Message::Undo)))
                .push(Space::new().width(4))
                .push(ur(Icon::Redo, d.redo.as_ref().map(|_| Message::Redo)));
        }
        container(bar)
            .padding([0, 8])
            .height(40)
            .width(Length::Fill)
            .style(|_| iced::widget::container::Style {
                border: iced::Border { color: LINE, width: 0.0, radius: 0.0.into() },
                ..theme::fill(PANEL, 0.0)
            })
            .into()
    }
}
