//! The About dialog: icon, name, version, a short description, the author,
//! the homepage, the license and the others' (the Licenses window), where
//! the settings are kept, the interface language and the update check.
//! The same in every app of the family.
//!
//! Groups parted by lines: who the program is; who made it with one row of
//! links; where its settings are; the language; the updates. One colour a
//! role: the text plain, the notes weak, the links as links.

use egui::{Key, TextureHandle, Ui};

use super::licenses::LicensesView;
use crate::i18n::LangChoice;
use crate::update::{Status, Updates, release_url, version_of};

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const LICENSE: &str = env!("CARGO_PKG_LICENSE");
/// Cargo joins several authors with `:`.
const AUTHORS: &str = env!("CARGO_PKG_AUTHORS");
/// Displayed icon size in points.
const ICON: f32 = 64.0;
/// The dialog's width in points: the description should fit on one line
/// in both languages.
const WIDTH: f32 = 380.0;
/// The space between the groups and the lines that part them.
const GAP: f32 = 8.0;
/// Between the links of a row.
const DOT: &str = "·";
/// Width of the language list, enough for its longest entry.
const LANG_WIDTH: f32 = 220.0;

#[derive(Default)]
pub struct AboutDialog {
    pub open: bool,
    /// Opened this frame: the key that opened it must not close it.
    pub fresh: bool,
    /// Interface language (kept in the settings).
    pub lang: LangChoice,
    icon: Option<TextureHandle>,
    /// The Licenses window is shown in place of the dialog; closed, it
    /// gives way to the dialog again.
    licenses: Option<LicensesView>,
}

impl AboutDialog {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.fresh = self.open;
    }

    /// Draws the dialog while it is open; closes it on the cross, Esc,
    /// Enter or a click outside. A language picked in it is applied at
    /// once and left in `lang` for the settings.
    pub fn show(&mut self, ctx: &egui::Context, updates: &mut Updates) {
        if !self.open {
            return;
        }
        if let Some(view) = &mut self.licenses {
            if view.show(ctx) {
                self.licenses = None;
                // The Esc that closed the licenses must not close About.
                self.fresh = true;
            }
            return;
        }
        let fresh = std::mem::take(&mut self.fresh);
        let mut show_licenses = None;
        let icon = super::app_icon(ctx, ICON, &mut self.icon);
        let modal = egui::Modal::new(egui::Id::unique("about")).show(ctx, |ui| {
            ui.set_width(WIDTH);
            // The cross in the top right corner, over the centred content
            // (a child Ui takes no room in the layout).
            let corner = egui::Rect::from_min_size(
                egui::pos2(ui.max_rect().right() - 24.0, ui.cursor().top()),
                egui::vec2(24.0, 24.0),
            );
            let closed = super::close_cross(&mut ui.new_child(egui::UiBuilder::new().max_rect(corner)));
            ui.vertical_centered(|ui| {
                ui.add_space(4.0);
                ui.image((icon.id(), egui::vec2(ICON, ICON)));
                ui.add_space(6.0);
                ui.heading(crate::APP_NAME);
                ui.weak(tr!(format!("Version {}", crate::VERSION), format!("Версия {}", crate::VERSION)));
                ui.add_space(GAP);
                // One sentence, the same as Cargo.toml's description and
                // the README tagline; the Russian one is written by hand.
                ui.label(tr!("Fast PDF viewer for Windows", "Быстрый просмотрщик PDF для Windows"));
                part(ui);
                if !AUTHORS.is_empty() {
                    let authors = AUTHORS.replace(':', ", ");
                    ui.label(tr!(format!("Author: {authors}"), format!("Автор: {authors}")));
                    ui.add_space(2.0);
                }
                match links(ui) {
                    Some(Link::Homepage) => {
                        if !crate::win::shell_open(REPOSITORY) {
                            log::warn!("could not open {REPOSITORY}");
                        }
                    }
                    Some(Link::License) => show_licenses = Some(LicensesView::default()),
                    Some(Link::ThirdParty) => show_licenses = Some(LicensesView::third_party()),
                    None => {}
                }
                part(ui);
                settings_place(ui);
                part(ui);
                // The label over the list, both centred; a fixed width
                // keeps the list from jumping when the language changes.
                ui.weak(tr!("Interface language", "Язык интерфейса"));
                let mut choice = self.lang;
                // A combo box lays itself out left to right, ignoring the
                // centring: indented by hand (`width` is its outer width).
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - LANG_WIDTH) / 2.0).max(0.0));
                    egui::ComboBox::from_id_salt("language")
                        .selected_text(choice.label())
                        .width(LANG_WIDTH)
                        .show_ui(ui, |ui| {
                            for c in LangChoice::ALL {
                                ui.selectable_value(&mut choice, c, c.label());
                            }
                        });
                });
                if choice != self.lang {
                    self.lang = choice;
                    crate::i18n::set_lang(choice.resolve());
                }
                part(ui);
                update_section(ui, updates);
                ui.add_space(4.0);
            });
            closed
        });
        let closed = modal.inner
            || (!fresh
                && (ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
                    || modal.should_close()));
        if show_licenses.is_some() {
            self.licenses = show_licenses;
        } else if closed {
            self.open = false;
        }
    }
}

/// The line between two groups, with room on either side.
fn part(ui: &mut Ui) {
    ui.add_space(GAP);
    ui.separator();
    ui.add_space(GAP);
}

/// A link of the dialog's row of links.
enum Link {
    Homepage,
    License,
    ThirdParty,
}

/// The homepage, the program's license and the others' on one line,
/// centred, a dot between them; the one clicked.
fn links(ui: &mut Ui) -> Option<Link> {
    let mut items = Vec::new();
    if !REPOSITORY.is_empty() {
        items.push((Link::Homepage, tr!("Homepage", "Сайт проекта").to_owned()));
    }
    if !LICENSE.is_empty() {
        items.push((Link::License, tr!(format!("{LICENSE} License"), format!("Лицензия {LICENSE}"))));
    }
    items.push((Link::ThirdParty, tr!("Third-party licenses…", "Сторонние лицензии…").to_owned()));
    // A row is laid out from the left: it is given its own width, which
    // the centred column then centres.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let width = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE).size().x;
    let space = ui.spacing().item_spacing.x;
    let texts: f32 = items.iter().map(|(_, text)| width(text)).sum();
    let dots = (items.len() - 1) as f32 * (width(DOT) + 2.0 * space);
    let size = egui::vec2(texts + dots, ui.spacing().interact_size.y);
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    let mut clicked = None;
    ui.allocate_ui_with_layout(size, layout, |ui| {
        for (i, (link, text)) in items.into_iter().enumerate() {
            if i > 0 {
                ui.weak(DOT);
            }
            let response = ui.link(text);
            let response = match link {
                Link::Homepage => response.on_hover_text(REPOSITORY),
                Link::ThirdParty => response.on_hover_text(tr!(
                    "PDFium, the code of the 3D readers, the libraries and the fonts",
                    "PDFium, код чтения 3D-моделей, библиотеки и шрифты"
                )),
                Link::License => response,
            };
            if response.clicked() {
                clicked = Some(link);
            }
        }
    });
    clicked
}

/// Where the settings are kept, weak, the file's path in the tooltip.
fn settings_place(ui: &mut Ui) {
    let stored = crate::settings::location();
    let place = ui.weak(if stored.portable {
        tr!("Settings are kept next to the program (portable)", "Настройки хранятся рядом с программой (портативно)")
    } else {
        tr!("Settings are kept in the user profile", "Настройки хранятся в профиле пользователя")
    });
    match &stored.file {
        Some(path) => place.on_hover_text(path.display().to_string()),
        None => place.on_hover_text(tr!("Settings are not saved", "Настройки не сохраняются")),
    };
}

/// The update check: the start-up option, a button to check now and the
/// outcome.
fn update_section(ui: &mut Ui, updates: &mut Updates) {
    let before = updates.enabled;
    ui.checkbox(
        &mut updates.enabled,
        tr!("Check for updates at start-up (once a day)", "Проверять обновления при запуске (раз в сутки)"),
    )
    .on_hover_text(tr!(
        "Asks api.github.com for the latest release; nothing else is sent, and nothing is downloaded until an update is installed",
        "Запрашивает у api.github.com последний выпуск; больше ничего не отправляется, и ничего не скачивается, пока не выбрана установка обновления"
    ));
    if updates.enabled && !before {
        updates.start_if_due(ui.ctx());
    }
    let checking = updates.status == Status::Checking;
    if ui.add_enabled(!checking, egui::Button::new(tr!("Check now", "Проверить сейчас"))).clicked() {
        updates.start(ui.ctx());
    }
    match &updates.status {
        Status::Unknown => {}
        Status::Checking => {
            ui.horizontal(|ui| {
                // Centred by hand, as the language list above.
                ui.add_space(((ui.available_width() - 110.0) / 2.0).max(0.0));
                ui.add(egui::Spinner::new());
                ui.weak(tr!("Checking…", "Проверка…"));
            });
        }
        Status::UpToDate => {
            ui.weak(tr!("This is the latest version", "Установлена последняя версия"));
        }
        Status::Newer(release) => {
            let version = version_of(&release.tag).to_owned();
            let url = release_url(&release.tag);
            if ui
                .link(tr!(format!("Version {version} is available"), format!("Доступна версия {version}")))
                .on_hover_text(url.as_str())
                .clicked()
                && !crate::win::shell_open(&url)
            {
                log::warn!("could not open {url}");
            }
            super::update_actions(ui, updates, &version);
        }
        Status::Failed(e) => {
            ui.weak(tr!("Could not check for updates", "Не удалось проверить обновления")).on_hover_text(e);
        }
    }
}
