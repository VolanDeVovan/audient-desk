//! What the window draws (spec §8.1): the header, a page, the right
//! column and the status line, and over them a menu or a sheet.

mod device;
mod firmware;
mod first_run;
mod header;
mod inputs;
mod matrix;
mod menus;
mod mixer;
mod sheets;
mod side;
mod status_bar;

// What every view names: the files below take it with `use super::*`.
use iced::widget::{Space, button, column, container, opaque, row, stack, text};
use iced::{Alignment, Color, Element, Length};

use super::controls::Bar;
use super::message::{Confirm, DriverMsg, Field, FieldMsg, FwAction, FwMsg, Menu, Message, Page, PresetMsg, WizardMsg};
use super::model::{self, GroupKind};
use super::state::{App, Wizard};
use super::theme::{self, BG, Icon, LINE, PANEL, TX, TX2, TX3, UI5, UI6, WARN};
use super::update::EDIT_FIELD;
use crate::desk::ops::Op;
use crate::desk::{Desk, OFF_DB};
use crate::ipc::{CardState, DeviceStatus};
use crate::profile::Profile;

impl App {
    pub fn view(&self) -> Element<'_, Message> {
        if let (Some(d), Some(p), Some(w)) = (self.device(), &self.profile, &self.wizard)
            && self.first_run_shown()
        {
            return self.first_run(p, d, w);
        }
        let body: Element<'_, Message> = match (self.device().or(self.ghost.as_ref()), &self.profile) {
            (Some(d), Some(p)) => {
                let page = match self.page {
                    Page::Mixer => self.mixer(p, d),
                    Page::Inputs => self.inputs_page(p, d),
                    Page::Device => self.device_page(p, d),
                };
                // The right column stays on every page (spec §8.1).
                row![page, self.right(p, d)].height(Length::Fill).into()
            }
            _ => Space::new().width(Length::Fill).height(Length::Fill).into(),
        };
        let main = column![self.header(), body, self.status_bar()];
        let base = container(main).style(|_| theme::fill(BG, 0.0)).width(Length::Fill).height(Length::Fill);
        let mut layers = stack![base];
        if let Some(sheet) = self.sheet() {
            let scrim = container(sheet).center(Length::Fill).style(|_| theme::fill(Color::from_rgba8(8, 9, 10, 0.55), 0.0));
            layers = layers.push(opaque(scrim));
        }
        layers.into()
    }
}
