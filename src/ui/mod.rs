//! User interface pieces shared by the apps of this family: the app icon
//! as a texture, the toolbar button with a painted icon (`icons`), the
//! theme switch, the About and update buttons, the close cross of a
//! dialog; the start screen (`start`).

pub mod about;
pub mod home;
pub mod icons;
pub mod licenses;
pub mod menu;
pub mod print;
pub mod sidebar;
pub mod toolbar;
pub mod view;

use egui::{Response, TextureHandle, TextureOptions, ThemePreference, Ui};
use icons::Icon;

use crate::settings::{DarkStyle, SidebarSide};
use crate::update::Updates;

/// The app icon as a texture for `points` wide, from the smallest embedded
/// size (64, 128, 256 px) that covers it at the display's pixel density;
/// kept in `cache` and replaced when that density changes.
pub fn app_icon(ctx: &egui::Context, points: f32, cache: &mut Option<TextureHandle>) -> TextureHandle {
    let px = (points * ctx.pixels_per_point()).round() as u32;
    let size = [64u32, 128, 256].into_iter().find(|&s| s >= px).unwrap_or(256);
    let n = size as usize;
    if cache.as_ref().is_none_or(|t| t.size() != [n, n]) {
        let image = egui::ColorImage::from_rgba_unmultiplied([n, n], crate::embedded_icon(size));
        let options = TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
        *cache = Some(ctx.load_texture(format!("app_icon_{size}"), image, options));
    }
    cache.clone().expect("set above")
}

/// A toolbar button with `icon` (`icons::SIZE` points) in the button's
/// text colour; `selected` gives it the look of a toggle that is on.
pub fn icon_button(ui: &mut Ui, icon: Icon, selected: bool, tip: &str) -> Response {
    let id = egui::IdSalt::new(("icon", icon));
    let resp = egui::Button::new(egui::Atom::custom(id, egui::Vec2::splat(icons::SIZE)))
        .selected(selected)
        .atom_ui(ui);
    let response = resp.response.clone().on_hover_text(tip);
    if let Some(rect) = resp.rect(id) {
        let visuals = ui.style().interact_selectable(&response, selected);
        icons::paint(ui.painter(), icon, rect.center(), icons::SIZE, visuals.text_color(), visuals.weak_bg_fill);
    }
    response
}

/// Opens the About window: an "i" in a circle.
pub fn about_button(ui: &mut Ui) -> Response {
    let tip = tr!(format!("About {} (F1)", crate::APP_NAME), format!("О программе {} (F1)", crate::APP_NAME));
    icon_button(ui, Icon::Info, false, &tip)
}

/// The theme after `theme` in the switch's cycle: as in Windows, light, dark.
pub fn next_theme(theme: ThemePreference) -> ThemePreference {
    match theme {
        ThemePreference::System => ThemePreference::Light,
        ThemePreference::Light => ThemePreference::Dark,
        ThemePreference::Dark => ThemePreference::System,
    }
}

/// The theme switch: a half-filled circle while following Windows, a sun
/// for the light theme, a moon for the dark one; a click moves on to the
/// next of the three (`next_theme`).
pub fn theme_button(ui: &mut Ui, theme: ThemePreference) -> Response {
    let tip = match theme {
        ThemePreference::System => tr!(
            "Theme: as in Windows (click: light)\nRight-click: appearance settings",
            "Тема: как в Windows (щелчок: светлая)\nПравый щелчок: оформление"
        ),
        ThemePreference::Light => tr!(
            "Theme: light (click: dark)\nRight-click: appearance settings",
            "Тема: светлая (щелчок: тёмная)\nПравый щелчок: оформление"
        ),
        ThemePreference::Dark => tr!(
            "Theme: dark (click: as in Windows)\nRight-click: appearance settings",
            "Тема: тёмная (щелчок: как в Windows)\nПравый щелчок: оформление"
        ),
    };
    let icon = match theme {
        ThemePreference::System => Icon::ThemeSystem,
        ThemePreference::Light => Icon::ThemeLight,
        ThemePreference::Dark => Icon::ThemeDark,
    };
    icon_button(ui, icon, false, tip)
}

/// The theme button's appearance menu. Returns `true` when a choice changed.
pub fn appearance_menu(response: &Response, style: &mut DarkStyle, auto_hide_scrollbars: &mut bool) -> bool {
    let before = (*style, *auto_hide_scrollbars);
    menu::context_menu(response, |ui| {
        for (value, label) in [(DarkStyle::Grey, tr!("Dark theme: grey", "Тёмная тема: серая")), (DarkStyle::Black, tr!("Dark theme: black", "Тёмная тема: чёрная"))] {
            if ui.radio_value(style, value, label).clicked() {
                ui.close();
            }
        }
        ui.separator();
        if ui.checkbox(auto_hide_scrollbars, tr!("Automatically hide scroll bars", "Автоматически скрывать полосы прокрутки")).changed() {
            ui.close();
        }
    });
    (*style, *auto_hide_scrollbars) != before
}

/// The context menu of the sidebar's button and of its tabs: the side of
/// the window it is on (as MetalMD's table of contents). Returns `true`
/// when the side changed.
pub fn sidebar_side_menu(response: &Response, side: &mut SidebarSide) -> bool {
    let before = *side;
    menu::context_menu(response, |ui| {
        for (value, label) in [(SidebarSide::Left, tr!("Sidebar on the left", "Боковая панель слева")), (SidebarSide::Right, tr!("Sidebar on the right", "Боковая панель справа"))] {
            if ui.radio_value(side, value, label).clicked() {
                ui.close();
            }
        }
    });
    *side != before
}

/// A newer release: its version with a download arrow in the link colour,
/// and the share received while its installer downloads. A click opens its
/// menu: install it (the installed copy only; `Updates::can_install`), stop
/// the download, open the release page. Shown right of About (or at the
/// toolbar's right end) only while `Updates::newer` is `Some`.
pub fn update_button(ui: &mut Ui, updates: &mut Updates) {
    let Some(tag) = updates.newer().map(str::to_owned) else { return };
    let version = crate::update::version_of(&tag).to_owned();
    let progress = updates.progress();
    let text = match progress {
        Some(p) => format!("{version} · {:.0}%", p * 100.0),
        None => version.clone(),
    };
    let id = egui::IdSalt::new("update_icon");
    let resp = egui::Button::new((egui::Atom::custom(id, egui::Vec2::splat(icons::SIZE)), text)).atom_ui(ui);
    let tip = if progress.is_some() {
        tr!(format!("Downloading version {version}"), format!("Загружается версия {version}"))
    } else if updates.can_install() {
        tr!(format!("Version {version} is available: install it or open its release page"), format!("Доступна версия {version}: установить или открыть страницу выпуска"))
    } else {
        tr!(format!("Version {version} is available: open its release page"), format!("Доступна версия {version}: открыть страницу выпуска"))
    };
    let response = resp.response.clone().on_hover_text(tip);
    if let Some(rect) = resp.rect(id) {
        let (link, fill) = (ui.visuals().hyperlink_color, ui.style().interact(&response).weak_bg_fill);
        icons::paint(ui.painter(), Icon::Download, rect.center(), icons::SIZE, link, fill);
    }
    egui::Popup::menu(&response).show(|ui| {
        update_actions(ui, updates, &version);
        if ui.button(tr!("Open the release page", "Открыть страницу выпуска")).clicked() {
            let url = crate::update::release_url(&tag);
            if !crate::win::shell_open(&url) {
                log::warn!("could not open {url}");
            }
        }
    });
}

/// Installing the newer release `version`, for the update button's menu
/// and About: install, the download's progress and its cancel, a failed
/// download and its retry. Nothing unless `Updates::can_install`.
pub fn update_actions(ui: &mut Ui, updates: &mut Updates, version: &str) {
    if !updates.can_install() {
        return;
    }
    let ctx = ui.ctx().clone();
    if let Some(p) = updates.progress() {
        ui.add(egui::ProgressBar::new(p).desired_width(220.0).show_percentage());
        if ui.button(tr!("Cancel the download", "Отменить загрузку")).clicked() {
            updates.cancel_download();
        }
        return;
    }
    let label = if updates.ready() {
        tr!(format!("Install version {version} now"), format!("Установить версию {version} сейчас"))
    } else if updates.download_error().is_some() {
        tr!(format!("Try installing version {version} again"), format!("Повторить установку версии {version}"))
    } else {
        tr!(format!("Install version {version}"), format!("Установить версию {version}"))
    };
    let install = ui.button(label).on_hover_text(tr!(
        "Downloads the installer, closes MetalPDF, installs the update and starts MetalPDF again",
        "Скачивает установщик, закрывает MetalPDF, устанавливает обновление и снова запускает MetalPDF"
    ));
    if install.clicked() {
        updates.start_download(&ctx);
    }
    if let Some(e) = updates.download_error() {
        ui.colored_label(ui.visuals().error_fg_color, tr!("The download failed", "Не удалось загрузить")).on_hover_text(e);
    }
}

/// A cross that closes a dialog; true when clicked.
pub fn close_cross(ui: &mut Ui) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
    let visuals = ui.style().interact(&response);
    if response.hovered() {
        ui.painter().rect_filled(rect, 3.0, visuals.bg_fill);
    }
    icons::paint(ui.painter(), Icon::Close, rect.center(), icons::SIZE, visuals.fg_stroke.color, visuals.bg_fill);
    response.on_hover_text(tr!("Close", "Закрыть")).clicked()
}
