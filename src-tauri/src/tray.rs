//! Значок в трее (Windows): состояние, подключить или отключить, открыть, выход.
//! Интернет закрыт (Kill Switch) — в меню появляется «Отключить блокировку».
//! Крестик окна прячет приложение сюда, VPN при этом продолжает работать.

use std::sync::{Arc, Mutex, PoisonError};

use abs_core::state::TunnelState;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_notification::NotificationExt;

use crate::i18n;
use crate::vpn::{Command, ErrorCode, Summary, Vpn};

pub struct Tray {
    icon: TrayIcon,
    status: MenuItem<Wry>,
    toggle: MenuItem<Wry>,
    /// Есть в меню, только пока интернет закрыт.
    unblock: MenuItem<Wry>,
    open: MenuItem<Wry>,
    quit: MenuItem<Wry>,
    menu: Menu<Wry>,
    /// Что показали в прошлый раз.
    shown: Mutex<Shown>,
    /// Название приложения: «ABS VPN» или «ABS VPN Test».
    name: String,
}

#[derive(Default)]
struct Shown {
    unblock: bool,
    error: Option<ErrorCode>,
}

/// Место «Отключить блокировку» в меню: сразу после «Подключить» или «Отключить».
const UNBLOCK_PLACE: usize = 3;

/// «Подключено · Германия», «Подключение», «Интернет заблокирован» или «Отключено».
fn status_line(summary: &Summary) -> String {
    match summary.error {
        Some(ErrorCode::Blocked) => return i18n::text(summary.lang, "home.error.blocked.title"),
        Some(ErrorCode::Portal) => return i18n::text(summary.lang, "home.error.portal.title"),
        _ => {}
    }
    match summary.state {
        TunnelState::On => {
            let text = i18n::text(summary.lang, "tray.on");
            match &summary.server {
                Some(server) => text.replace("{server}", server),
                None => text.replace(" · {server}", ""),
            }
        }
        TunnelState::Connecting | TunnelState::Reconnecting => {
            i18n::text(summary.lang, "tray.connecting")
        }
        TunnelState::Off => i18n::text(summary.lang, "tray.off"),
    }
}

impl Tray {
    pub fn refresh(&self, summary: &Summary) {
        let line = status_line(summary);
        let toggle = if summary.state == TunnelState::Off {
            "tray.connect"
        } else {
            "tray.disconnect"
        };
        let _ = self.status.set_text(&line);
        let _ = self.toggle.set_text(i18n::text(summary.lang, toggle));
        let _ = self
            .unblock
            .set_text(i18n::text(summary.lang, "home.action.unblock"));
        let _ = self.open.set_text(i18n::text(summary.lang, "tray.open"));
        let _ = self.quit.set_text(i18n::text(summary.lang, "tray.quit"));
        let _ = self
            .icon
            .set_tooltip(Some(format!("{}\n{line}", self.name)));
        let blocked = summary.error == Some(ErrorCode::Blocked);
        let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        if shown.unblock != blocked {
            let changed = if blocked {
                self.menu.insert(&self.unblock, UNBLOCK_PLACE)
            } else {
                self.menu.remove(&self.unblock)
            };
            if changed.is_ok() {
                shown.unblock = blocked;
            }
        }
        if shown.error != summary.error {
            shown.error = summary.error;
            if let Some(error) = summary.error {
                self.warn(summary, error);
            }
        }
    }

    /// Окно спрятано, а VPN нужна помощь человека: без уведомления он увидит только, что
    /// интернет перестал работать.
    fn warn(&self, summary: &Summary, error: ErrorCode) {
        let app = self.icon.app_handle();
        let visible = app
            .get_webview_window("main")
            .and_then(|window| window.is_visible().ok())
            .unwrap_or(false);
        // Нет сети во время подключения — ждём её сами, помогать не нужно.
        if visible || (error == ErrorCode::Offline && summary.state != TunnelState::Off) {
            return;
        }
        let key = error.text_key();
        let text = match error {
            ErrorCode::Blocked => "tray.blockedText".to_string(),
            ErrorCode::Portal => "tray.portalText".to_string(),
            // VPN уже работал и вернётся сам.
            ErrorCode::ServerDown if summary.state != TunnelState::Off => {
                format!("{key}.textWaiting")
            }
            _ => format!("{key}.text"),
        };
        let _ = app
            .notification()
            .builder()
            .title(i18n::text(summary.lang, &format!("{key}.title")))
            .body(i18n::text(summary.lang, &text))
            .show();
    }
}

pub fn create(app: &AppHandle, vpn: &Arc<Vpn>) -> tauri::Result<Tray> {
    let item = |id: &str, enabled: bool| MenuItem::with_id(app, id, id, enabled, None::<&str>);
    let (status, toggle, unblock, open, quit_item) = (
        item("status", false)?,
        item("toggle", true)?,
        item("unblock", true)?,
        item("open", true)?,
        item("quit", true)?,
    );
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &toggle,
            &open,
            &PredefinedMenuItem::separator(app)?,
            &quit_item,
        ],
    )?;
    let mut builder = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => crate::show_window(app),
            "toggle" => {
                if let Some(vpn) = app.try_state::<Arc<Vpn>>() {
                    vpn.send(Command::Toggle);
                }
            }
            "unblock" => {
                if let Some(vpn) = app.try_state::<Arc<Vpn>>() {
                    vpn.send(Command::ReleaseBlock);
                }
            }
            // Отключает VPN и закрывает приложение.
            "quit" => match app.try_state::<Arc<Vpn>>() {
                Some(vpn) => vpn.send(Command::Quit),
                None => app.exit(0),
            },
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::show_window(tray.app_handle());
            }
        });
    // Картинка ровно того размера, что рисует трей: сжатая из большой выглядит рваной.
    #[cfg(windows)]
    let icon = {
        use tauri_plugin_abs_vpn::icon::{RESOURCE, tray_size};
        let size = tray_size();
        tauri::image::Image::from_icon_resource(RESOURCE, size, size).ok()
    };
    #[cfg(not(windows))]
    let icon: Option<tauri::image::Image<'_>> = None;
    if let Some(icon) = icon.or_else(|| app.default_window_icon().cloned()) {
        builder = builder.icon(icon);
    }
    let tray = Tray {
        icon: builder.build(app)?,
        status,
        toggle,
        unblock,
        open,
        quit: quit_item,
        menu,
        shown: Mutex::default(),
        name: app
            .config()
            .product_name
            .clone()
            .unwrap_or_else(|| app.package_info().name.clone()),
    };
    tray.refresh(&vpn.summary());
    Ok(tray)
}

/// Окно спрятали в трей первый раз: объясняем, где теперь приложение.
pub fn hint(app: &AppHandle, vpn: &Vpn) {
    if !vpn.take_tray_hint() {
        return;
    }
    let lang = vpn.lang();
    let _ = app
        .notification()
        .builder()
        .title(i18n::text(lang, "tray.hintTitle"))
        .body(i18n::text(lang, "tray.hintText"))
        .show();
}
