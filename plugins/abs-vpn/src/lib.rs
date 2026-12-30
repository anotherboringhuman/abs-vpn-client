//! Плагин VPN: всё, что зависит от ОС.
//!
//! Хранилище секретов (Windows — DPAPI, Android — Keystore), сведения об устройстве для заголовков
//! подписки и туннель: на Windows — команды службе по каналу, на Android — процессу `:vpn`.
//!
//! Команд для интерфейса у плагина нет: его вызывает только Rust, поэтому из WebView
//! нельзя ни расшифровать ключ, ни зашифровать что-то своё.

use std::collections::BTreeMap;

use abs_core::apps::{Apps, Chosen, Done};
use abs_core::ipc::RequestError;
#[cfg(windows)]
use abs_core::ipc::{Request, Response};
use abs_core::key::Device;
pub use abs_core::launch::Labels;
use abs_core::probe::Item;
use abs_core::route::{Hit, Query};
use abs_core::state::Status;
use abs_core::{AppConfig, Secret};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{
    Manager, Runtime,
    plugin::{Builder, TauriPlugin},
};

#[cfg(target_os = "android")]
mod android;
#[cfg(windows)]
mod autostart;
#[cfg(windows)]
mod games;
#[cfg(target_os = "android")]
mod geo_jni;
#[cfg(windows)]
pub mod icon;
#[cfg(windows)]
mod installer;
#[cfg(any(windows, test))]
mod neighbours;
#[cfg(windows)]
mod programs;
#[cfg(windows)]
mod running;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_pipe;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(target_os = "android")]
    #[error(transparent)]
    PluginInvoke(#[from] tauri::plugin::mobile::PluginInvokeError),
    #[error("хранилище ключей: {0}")]
    Vault(String),
    /// Служба Windows или процесс VPN на Android недоступны либо ответили не по правилам.
    #[error("служба: {0}")]
    Service(String),
    /// На этой платформе туннеля пока нет.
    #[error("туннель на этой платформе появится позже")]
    Unsupported,
}

impl Error {
    /// Расшифровать точно не получится: данные испорчены или ключа шифрования больше нет.
    /// Временные сбои хранилища (Android Keystore сразу после загрузки) — не навсегда.
    pub fn is_permanent(&self) -> bool {
        match self {
            #[cfg(target_os = "android")]
            Self::PluginInvoke(e) => e.to_string().contains("vault: broken"),
            Self::Vault(_) => true,
            Self::Service(_) | Self::Unsupported => false,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Что ответил туннель на «подключить». Чем кончилось подключение, приходит в `tunnel_watch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connect {
    /// Команда принята.
    Started,
    /// Конфиг или id сервера не подошли.
    Refused(RequestError),
    /// Android: человек ещё не разрешил приложению VPN.
    NeedsPermission,
}

/// Запущенное ядро для проверки задержек: вход SOCKS5 на `127.0.0.1`.
#[derive(Debug)]
pub struct ProbeCore {
    pub port: u16,
    pub password: Secret<String>,
    /// Соединение со службой: пока оно открыто, ядро работает.
    #[cfg(windows)]
    _pipe: std::fs::File,
}

/// Почему ядро для проверки не запустилось.
#[derive(Debug)]
pub enum ProbeError {
    /// Ядро не приняло какой-то из серверов.
    Rejected,
    Offline,
    Unavailable(String),
}

/// Новость от туннеля.
#[derive(Debug, Clone)]
pub struct Update {
    /// `None` — туннель недоступен (служба Windows не отвечает).
    pub status: Option<Status>,
    /// Android: система останавливала VPN, пора один раз попросить снять ограничение батареи.
    pub killed: bool,
    /// Android: включено ли «Блокировать соединения без VPN». `None` — узнать сейчас нельзя:
    /// система отвечает, только пока VPN работает.
    pub lockdown: Option<bool>,
    /// Какие приложения и сайты сейчас идут мимо туннеля, только через него или через свою локацию.
    /// Пусто — через VPN идут все.
    pub split: Done,
}

/// Приложение для экрана «Приложения».
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledApp {
    /// Имя пакета Android или программа Windows (`abs_core::apps::Apps`).
    pub id: String,
    /// Название, как в меню телефона или в меню «Пуск».
    pub name: String,
    /// Windows: где лежит программа, которую человек добавил сам.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Windows: на диске её сейчас нет.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    /// Windows: название программы из списка, которая её запустила.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Windows: внутри неё лежат игры, и отмечаются они отдельно (Steam).
    #[serde(
        default,
        rename = "gamesApart",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub games_apart: bool,
}

/// Чем кончилось окно «Добавить программу».
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Picked {
    Added(InstalledApp),
    Cancelled,
    /// Это не программа или само приложение: оно всегда идёт через VPN.
    Refused,
}

/// С этим ключом Windows запускает приложение при входе в систему: сразу в трее, без окна.
pub const HIDDEN: &str = "--hidden";

/// С этим ключом установщик запускает приложение после обновления, если VPN был включён.
pub const RESUME: &str = "--connect";

/// Чем кончился запуск установки новой версии.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    /// Установщик Windows запущен или открыто окно установки Android.
    Started,
    /// Человек отказался дать права администратора.
    Cancelled,
    /// Android: человек не разрешил приложению устанавливать обновления.
    NeedsPermission,
}

/// Как подключаться.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// Подключает человек: не получилось — сразу говорим об этом.
    Human,
    /// Подключается само приложение: сети может ещё не быть, ждём её и повторяем.
    App,
}

/// Запуск вместе с Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autostart {
    On,
    Off,
    /// Человек выключил его в диспетчере задач или в параметрах Windows.
    TurnedOff,
}

/// Доступ к возможностям ОС из Rust: `app.abs_vpn()`.
pub struct AbsVpn<R: Runtime> {
    #[cfg(target_os = "android")]
    handle: tauri::plugin::PluginHandle<R>,
    _runtime: std::marker::PhantomData<fn() -> R>,
}

impl<R: Runtime> AbsVpn<R> {
    /// Шифрует данные ключом, который знает только система и только для этого пользователя
    /// (Windows) или этого приложения (Android).
    pub fn seal(&self, data: &[u8]) -> Result<Vec<u8>> {
        #[cfg(target_os = "android")]
        return android::seal(&self.handle, data);
        #[cfg(windows)]
        return windows::seal(data);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = data;
            Err(Error::Vault("нет хранилища на этой ОС".into()))
        }
    }

    /// Расшифровывает то, что зашифровал `seal`.
    pub fn open(&self, data: &[u8]) -> Result<Vec<u8>> {
        #[cfg(target_os = "android")]
        return android::open(&self.handle, data);
        #[cfg(windows)]
        return windows::open(data);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = data;
            Err(Error::Vault("нет хранилища на этой ОС".into()))
        }
    }

    /// ОС, её версия и модель устройства.
    pub fn device(&self) -> Device {
        #[cfg(target_os = "android")]
        return android::device(&self.handle);
        #[cfg(windows)]
        return windows::device();
        #[cfg(not(any(windows, target_os = "android")))]
        Device {
            os: std::env::consts::OS.into(),
            os_version: String::new(),
            model: String::new(),
        }
    }
}

impl<R: Runtime> AbsVpn<R> {
    /// Настоящий туннель есть на этой платформе.
    pub const fn tunnel_supported(&self) -> bool {
        cfg!(any(windows, target_os = "android"))
    }

    /// Подключиться к серверу. `config` — элемент подписки без изменений: готовит его служба
    /// (Windows) или плагин (Android). `labels` — надписи для уведомления и плитки Android.
    /// Выбор человека служба Windows получает раньше (`tunnel_apps`), а на Android сайты и локации
    /// — часть самого запуска.
    pub fn tunnel_connect(
        &self,
        server: &str,
        config: Secret<Value>,
        app: &AppConfig,
        labels: &Labels,
        chosen: &Chosen,
        who: Who,
    ) -> Result<Connect> {
        #[cfg(windows)]
        let _ = (app, labels, chosen);
        #[cfg(windows)]
        return windows_connect(server, config, who == Who::App);
        #[cfg(target_os = "android")]
        let _ = who;
        #[cfg(target_os = "android")]
        return android::connect(&self.handle, server, &config, app, labels, chosen);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = (server, config, app, labels, chosen, who);
            Err(Error::Unsupported)
        }
    }

    /// Android: сохранить запуск, не подключаясь: его включат плитка и виджеты. Работающий VPN
    /// возьмёт из него новые сайты и локации после `tunnel_apps`.
    pub fn tunnel_stage(
        &self,
        server: &str,
        config: &Secret<Value>,
        app: &AppConfig,
        labels: &Labels,
        chosen: &Chosen,
    ) -> Result<()> {
        #[cfg(target_os = "android")]
        return android::stage(&self.handle, server, config, app, labels, chosen);
        #[cfg(not(target_os = "android"))]
        {
            let _ = (server, config, app, labels, chosen);
            Ok(())
        }
    }

    /// Android: предложить человеку поставить виджет (`button` или `status`). `false` — рабочий
    /// стол так не умеет, виджет ставят из его меню.
    pub fn pin_widget(&self, kind: &str) -> bool {
        #[cfg(target_os = "android")]
        return android::pin_widget(&self.handle, kind);
        #[cfg(not(target_os = "android"))]
        {
            let _ = kind;
            false
        }
    }

    /// Какие приложения и сайты идут через VPN. Включённый VPN берёт выбор сразу: на экране недолго
    /// «Подключение», а если сервер в этот момент не ответил, VPN пробует дальше. Выключенный
    /// Android помнит выбор для плитки и перезагрузки, служба Windows — пока сама работает.
    pub fn tunnel_apps(&self, chosen: &Chosen) -> Result<()> {
        #[cfg(target_os = "android")]
        return android::set_apps(&self.handle, &chosen.choice.rules());
        #[cfg(windows)]
        return windows_apps(chosen);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = chosen;
            Ok(())
        }
    }

    /// Приложения телефона или программы компьютера; среди них — выбранные раньше (`apps`).
    /// Читаются с диска: вызывать не в главном потоке.
    pub fn installed_apps(&self, apps: &Apps) -> Result<Vec<InstalledApp>> {
        #[cfg(target_os = "android")]
        let _ = apps;
        #[cfg(target_os = "android")]
        return android::installed_apps(&self.handle);
        #[cfg(windows)]
        return programs::installed(apps);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = apps;
            Err(Error::Unsupported)
        }
    }

    /// Значки этих приложений: id → картинка для `<img>` (`data:`).
    pub fn app_icons(&self, ids: &[String]) -> Result<BTreeMap<String, String>> {
        #[cfg(target_os = "android")]
        let (kind, icons) = ("webp", android::app_icons(&self.handle, ids)?);
        #[cfg(windows)]
        let (kind, icons) = ("png", programs::icons(ids)?);
        #[cfg(not(any(windows, target_os = "android")))]
        let (kind, icons) = {
            let _ = ids;
            ("", BTreeMap::<String, String>::new())
        };
        Ok(icons
            .into_iter()
            .map(|(id, data)| (id, format!("data:image/{kind};base64,{data}")))
            .collect())
    }

    /// Windows: окно «Открыть» для программы, которой нет в списке. Ждёт человека: вызывать
    /// в отдельном потоке. `owner` — HWND окна числом, `title` и `kind` — надписи.
    pub fn pick_app(&self, owner: isize, title: &str, kind: &str) -> Result<Picked> {
        #[cfg(windows)]
        return programs::pick(owner, title, kind);
        #[cfg(not(windows))]
        {
            let _ = (owner, title, kind);
            Err(Error::Unsupported)
        }
    }

    /// Windows: закрывать интернет, если VPN оборвался. При включённом VPN действует сразу.
    /// На Android это настройка самой системы.
    pub fn tunnel_kill_switch(&self, on: bool) -> Result<()> {
        #[cfg(windows)]
        return match windows_pipe::request(&Request::SetKillSwitch { on })? {
            Response::Ok => Ok(()),
            _ => Err(Error::Service("блокировка не изменилась".into())),
        };
        #[cfg(not(windows))]
        {
            let _ = on;
            Ok(())
        }
    }

    /// Сеть просит войти на своей странице, и человек согласился. Windows: служба
    /// приостанавливает VPN; когда функция вернулась, страницу можно открывать.
    /// Android: открывает настройки Wi-Fi — вход предлагает сама система.
    pub fn tunnel_sign_in(&self) -> Result<()> {
        #[cfg(windows)]
        return match windows_pipe::request(&Request::SignIn {})? {
            Response::Ok => Ok(()),
            _ => Err(Error::Service(
                "интернет для страницы входа не открылся".into(),
            )),
        };
        #[cfg(target_os = "android")]
        return android::settings(&self.handle, "wifiSettings");
        #[cfg(not(any(windows, target_os = "android")))]
        Err(Error::Unsupported)
    }

    /// Отдаёт системе скачанный файл новой версии. Ждёт ответа человека: вызывать в отдельном
    /// потоке. Windows: файл ещё раз сверяется с `sha256` и заперт до выхода из приложения;
    /// `resume` — включить VPN после установки. Android поднимает VPN сам (`BootReceiver.kt`).
    pub fn install(&self, path: &std::path::Path, sha256: &str, resume: bool) -> Result<Install> {
        #[cfg(windows)]
        return installer::run(path, sha256, resume);
        #[cfg(target_os = "android")]
        let _ = (sha256, resume);
        #[cfg(target_os = "android")]
        return android::install(&self.handle, path);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = (path, sha256, resume);
            Err(Error::Unsupported)
        }
    }

    /// Android: системные настройки VPN, где включается «Блокировать соединения без VPN».
    pub fn vpn_settings(&self) {
        #[cfg(target_os = "android")]
        let _ = android::settings(&self.handle, "vpnSettings");
    }

    /// Windows: запускать приложение при входе в систему. `asked` — попросил человек: тогда
    /// отменяем и запрет из диспетчера задач.
    pub fn set_autostart(&self, on: bool, asked: bool) -> Result<()> {
        #[cfg(windows)]
        return autostart::set(on, asked);
        #[cfg(not(windows))]
        {
            let _ = (on, asked);
            Ok(())
        }
    }

    pub fn autostart(&self) -> Autostart {
        #[cfg(windows)]
        return autostart::get();
        #[cfg(not(windows))]
        Autostart::Off
    }

    /// Windows: запускает службу, если она остановлена. `false` — она и так работает или запускается.
    pub fn start_service(&self) -> Result<bool> {
        #[cfg(windows)]
        return windows_pipe::start_service();
        #[cfg(not(windows))]
        Err(Error::Unsupported)
    }

    pub fn tunnel_disconnect(&self) -> Result<()> {
        #[cfg(windows)]
        return windows_pipe::request(&Request::Disconnect {}).map(|_| ());
        #[cfg(target_os = "android")]
        return android::disconnect(&self.handle);
        #[cfg(not(any(windows, target_os = "android")))]
        Err(Error::Unsupported)
    }

    /// Вызывает `on_update` при каждом изменении состояния туннеля, пока живо приложение.
    pub fn tunnel_watch(&self, on_update: impl FnMut(Update) + Send + 'static) {
        #[cfg(windows)]
        {
            let mut on_update = on_update;
            let _ = std::thread::Builder::new()
                .name("tunnel-watch".into())
                .spawn(move || {
                    windows_pipe::watch(move |status| {
                        on_update(Update {
                            split: status.as_ref().map(Status::done).unwrap_or_default(),
                            status,
                            killed: false,
                            lockdown: None,
                        });
                    })
                });
        }
        #[cfg(target_os = "android")]
        android::watch(&self.handle, on_update);
        #[cfg(not(any(windows, target_os = "android")))]
        drop(on_update);
    }

    /// Запускает отдельное ядро для проверки задержек (`abs_core::probe`). Работает и при
    /// включённом VPN: соединения идут мимо туннеля.
    pub fn probe_start(&self, items: &[Item]) -> std::result::Result<ProbeCore, ProbeError> {
        #[cfg(windows)]
        return windows_probe(items);
        #[cfg(target_os = "android")]
        return android::probe_start(&self.handle, items);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = items;
            Err(ProbeError::Unavailable("нет проверки на этой ОС".into()))
        }
    }

    pub fn probe_stop(&self, core: ProbeCore) {
        drop(core);
        #[cfg(target_os = "android")]
        android::probe(&self.handle, "probeStop");
    }

    /// Тестовая сборка: какое правило владельца сработает для сайта (`abs_core::route`).
    /// Сам вопрос наружу не уходит. На Android занимает ядро для проверки: одновременно
    /// с проверкой задержек не вызывать.
    pub fn route(
        &self,
        config: &Secret<Value>,
        query: &Query,
        app: &AppConfig,
    ) -> std::result::Result<Vec<Hit>, ProbeError> {
        #[cfg(windows)]
        let _ = app;
        #[cfg(windows)]
        return windows_route(config, query);
        #[cfg(target_os = "android")]
        return android::route(&self.handle, config, query, app);
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = (config, query, app);
            Err(ProbeError::Unavailable("нет проверки на этой ОС".into()))
        }
    }

    /// Проверка закончена. Android: процесс `:probe` больше не нужен.
    pub fn probe_end(&self) {
        #[cfg(target_os = "android")]
        android::probe(&self.handle, "probeEnd");
    }

    /// Android: системное окно «Разрешить VPN». `true` — разрешение есть. Ждёт ответа человека,
    /// поэтому вызывать в отдельном потоке.
    pub fn tunnel_grant(&self) -> bool {
        #[cfg(target_os = "android")]
        return android::grant(&self.handle);
        #[cfg(not(target_os = "android"))]
        true
    }

    /// Android: системное окно «Разрешить работу в фоне» (снять ограничение батареи).
    pub fn allow_background(&self) {
        #[cfg(target_os = "android")]
        android::allow_background(&self.handle);
    }

    /// Работающие программы, которые вмешиваются в сеть: для отчёта в поддержку. Только из нашего
    /// списка, остальные не называем. На Android список программ не просим.
    pub fn neighbours(&self) -> Vec<&'static str> {
        #[cfg(windows)]
        return neighbours::known(&running::names(), windows_pipe::driver_works);
        #[cfg(not(windows))]
        Vec::new()
    }

    /// Язык системы: `ru`, `en` или что-то другое двумя буквами.
    pub fn system_language(&self) -> String {
        #[cfg(windows)]
        return windows::language();
        #[cfg(target_os = "android")]
        return android::language(&self.handle);
        #[cfg(not(any(windows, target_os = "android")))]
        String::new()
    }
}

/// Windows: команда службе. Конфиг готовит она сама.
#[cfg(windows)]
fn windows_connect(server: &str, config: Secret<Value>, patient: bool) -> Result<Connect> {
    let request = Request::Connect {
        server: server.to_string(),
        config,
        patient,
    };
    match windows_pipe::request(&request)? {
        Response::Ok => Ok(Connect::Started),
        Response::Error { code } => Ok(Connect::Refused(code)),
        _ => Err(Error::Service("неожиданный ответ службы".into())),
    }
}

/// Windows: выбор программ и сайтов. Пути — с настоящими именами папок: программу могли переставить,
/// а ядру важен и регистр букв.
#[cfg(windows)]
fn windows_apps(chosen: &Chosen) -> Result<()> {
    let choice = programs::request(&chosen.choice);
    let request = Request::SetApps {
        mode: choice.mode,
        apps: choice.apps,
        helpers: choice.helpers,
        apart: choice.apart,
        places: choice.places,
        sites: choice.sites,
        servers: chosen.servers.clone(),
    };
    match windows_pipe::request(&request)? {
        Response::Ok => Ok(()),
        _ => Err(Error::Service("выбор программ не принят".into())),
    }
}

#[cfg(windows)]
fn windows_probe(items: &[Item]) -> std::result::Result<ProbeCore, ProbeError> {
    let request = Request::Probe {
        items: items.to_vec(),
    };
    let unavailable = |why: &str| ProbeError::Unavailable(why.into());
    match windows_pipe::hold(&request) {
        Ok((pipe, Response::Probe { port, password })) => Ok(ProbeCore {
            port,
            password,
            _pipe: pipe,
        }),
        Ok((_, Response::Error { code })) => Err(match code {
            RequestError::BadConfig => ProbeError::Rejected,
            RequestError::Offline => ProbeError::Offline,
            _ => unavailable("служба отказала"),
        }),
        Ok(_) => Err(unavailable("неожиданный ответ службы")),
        Err(e) => Err(unavailable(&e.to_string())),
    }
}

#[cfg(windows)]
fn windows_route(
    config: &Secret<Value>,
    query: &Query,
) -> std::result::Result<Vec<Hit>, ProbeError> {
    let request = Request::Route {
        config: config.clone(),
        host: query.name(),
        ip: query.ip,
    };
    match windows_pipe::request(&request) {
        Ok(Response::Route { hits }) => Ok(hits),
        Ok(Response::Error { code }) => Err(match code {
            RequestError::BadConfig => ProbeError::Rejected,
            code => ProbeError::Unavailable(format!("служба отказала ({code:?})")),
        }),
        Ok(_) => Err(ProbeError::Unavailable("неожиданный ответ службы".into())),
        Err(e) => Err(ProbeError::Unavailable(e.to_string())),
    }
}

pub trait AbsVpnExt<R: Runtime> {
    fn abs_vpn(&self) -> &AbsVpn<R>;
}

impl<R: Runtime, T: Manager<R>> AbsVpnExt<R> for T {
    fn abs_vpn(&self) -> &AbsVpn<R> {
        self.state::<AbsVpn<R>>().inner()
    }
}

/// Плагин для `tauri::Builder::plugin`.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("abs-vpn")
        .setup(|app, _api| {
            #[cfg(target_os = "android")]
            let handle = _api.register_android_plugin("top.absvpn.vpn", "VpnPlugin")?;
            app.manage(AbsVpn::<R> {
                #[cfg(target_os = "android")]
                handle,
                _runtime: std::marker::PhantomData,
            });
            Ok(())
        })
        .build()
}
