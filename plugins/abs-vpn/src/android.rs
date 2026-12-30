//! Android: вызовы `VpnPlugin.kt` — шифрование ключом из Android Keystore, сведения об устройстве
//! и туннель. Сам туннель живёт в процессе `:vpn` (`AbsVpnService.kt`): здесь мы готовим для него
//! запуск (`abs_core::launch`), передаём команды и слушаем его состояние.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use abs_core::apps::{Chosen, Done, Split};
use abs_core::geo::GeoBases;
use abs_core::ipc::RequestError;
use abs_core::key::Device;
use abs_core::launch::{self, Labels};
use abs_core::prepare::Platform;
use abs_core::probe::{self, Entry, Item};
use abs_core::route::{self, Hit, Query};
use abs_core::routing;
use abs_core::state::Status;
use abs_core::{AppConfig, Secret};
use abs_geo::{GEOIP, GEOSITE};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::Runtime;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::plugin::PluginHandle;

use crate::{Connect, Error, Install, InstalledApp, ProbeCore, ProbeError, Result, Update};

#[derive(Serialize, Deserialize)]
struct Data {
    data: String,
}

fn call<R: Runtime>(handle: &PluginHandle<R>, command: &str, data: &[u8]) -> Result<Vec<u8>> {
    let out: Data = handle.run_mobile_plugin(
        command,
        Data {
            data: STANDARD.encode(data),
        },
    )?;
    STANDARD
        .decode(out.data)
        .map_err(|e| Error::Vault(format!("ответ Keystore: {e}")))
}

pub fn seal<R: Runtime>(handle: &PluginHandle<R>, data: &[u8]) -> Result<Vec<u8>> {
    call(handle, "seal", data)
}

pub fn open<R: Runtime>(handle: &PluginHandle<R>, data: &[u8]) -> Result<Vec<u8>> {
    call(handle, "open", data)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceInfo {
    os_version: String,
    model: String,
}

pub fn device<R: Runtime>(handle: &PluginHandle<R>) -> Device {
    let info: Option<DeviceInfo> = handle.run_mobile_plugin("deviceInfo", ()).ok();
    Device {
        os: "Android".into(),
        os_version: info
            .as_ref()
            .map(|i| i.os_version.clone())
            .unwrap_or_default(),
        model: info.map(|i| i.model).unwrap_or_default(),
    }
}

pub fn language<R: Runtime>(handle: &PluginHandle<R>) -> String {
    #[derive(Deserialize)]
    struct Info {
        #[serde(default)]
        language: String,
    }
    handle
        .run_mobile_plugin::<Info>("deviceInfo", ())
        .map(|info| info.language)
        .unwrap_or_default()
}

// ------------------------------------------------------------ туннель

/// Геобазы, с которыми подключится `:vpn`: скачанные или, если их нет, вшитые (`Geo.kt`).
#[derive(Deserialize)]
struct GeoDir {
    dir: PathBuf,
    /// Папка для временных файлов.
    cache: PathBuf,
}

fn geo<R: Runtime>(handle: &PluginHandle<R>) -> Result<(GeoBases, GeoDir)> {
    let place: GeoDir = handle.run_mobile_plugin("geoDir", ())?;
    let read = |name: &str| {
        std::fs::read(place.dir.join(name))
            .map_err(|e| Error::Service(format!("геобаза не читается ({})", e.kind())))
    };
    let bases = GeoBases::parse(&read(GEOIP)?, &read(GEOSITE)?)
        .map_err(|e| Error::Service(e.to_string()))?;
    Ok((bases, place))
}

#[derive(Serialize)]
struct LaunchArgs<'a> {
    launch: &'a str,
}

/// Готовит элемент подписки для процесса `:vpn`. `None` — конфиг не годится.
fn build<R: Runtime>(
    handle: &PluginHandle<R>,
    server: &str,
    config: &Secret<Value>,
    app: &AppConfig,
    labels: &Labels,
    chosen: &Chosen,
) -> Result<Option<Secret<String>>> {
    let geo = geo(handle)?.0;
    let built = launch::build(server, config.expose(), &geo, app, labels, chosen);
    Ok(built.ok().map(|(launch, _notes)| launch))
}

/// Сохраняет запуск, не подключаясь: его включат плитка и виджеты.
pub fn stage<R: Runtime>(
    handle: &PluginHandle<R>,
    server: &str,
    config: &Secret<Value>,
    app: &AppConfig,
    labels: &Labels,
    chosen: &Chosen,
) -> Result<()> {
    let Some(launch) = build(handle, server, config, app, labels, chosen)? else {
        return Err(Error::Service("конфиг не годится".into()));
    };
    let launch = launch.expose();
    Ok(handle.run_mobile_plugin("tunnelStage", LaunchArgs { launch })?)
}

/// Окно Android «Добавить на главный экран». `false` — лаунчер так не умеет.
pub fn pin_widget<R: Runtime>(handle: &PluginHandle<R>, kind: &str) -> bool {
    #[derive(Serialize)]
    struct Args<'a> {
        kind: &'a str,
    }
    #[derive(Deserialize)]
    struct Reply {
        asked: bool,
    }
    handle
        .run_mobile_plugin::<Reply>("pinWidget", Args { kind })
        .is_ok_and(|reply| reply.asked)
}

/// Готовит элемент подписки и просит процесс `:vpn` подключиться.
pub fn connect<R: Runtime>(
    handle: &PluginHandle<R>,
    server: &str,
    config: &Secret<Value>,
    app: &AppConfig,
    labels: &Labels,
    chosen: &Chosen,
) -> Result<Connect> {
    let Some(launch) = build(handle, server, config, app, labels, chosen)? else {
        return Ok(Connect::Refused(RequestError::BadConfig));
    };
    #[derive(Deserialize)]
    struct Reply {
        result: String,
    }
    let reply: Reply = handle.run_mobile_plugin(
        "tunnelConnect",
        LaunchArgs {
            launch: launch.expose(),
        },
    )?;
    match reply.result.as_str() {
        "ok" => Ok(Connect::Started),
        "permission" => Ok(Connect::NeedsPermission),
        _ => Err(Error::Service("служба VPN не запустилась".into())),
    }
}

/// Сохраняет для `:vpn` выбор приложений (`Apps::rules`). Включённый VPN берёт его сразу.
pub fn set_apps<R: Runtime>(handle: &PluginHandle<R>, rules: &str) -> Result<()> {
    #[derive(Serialize)]
    struct Args<'a> {
        rules: &'a str,
    }
    Ok(handle.run_mobile_plugin("tunnelApps", Args { rules })?)
}

/// Приложения из меню телефона.
pub fn installed_apps<R: Runtime>(handle: &PluginHandle<R>) -> Result<Vec<InstalledApp>> {
    #[derive(Deserialize)]
    struct Reply {
        apps: Vec<InstalledApp>,
    }
    let reply: Reply = handle.run_mobile_plugin("installedApps", ())?;
    Ok(reply.apps)
}

/// Значки приложений: имя пакета → WebP в base64.
pub fn app_icons<R: Runtime>(
    handle: &PluginHandle<R>,
    ids: &[String],
) -> Result<BTreeMap<String, String>> {
    #[derive(Serialize)]
    struct Args<'a> {
        ids: &'a [String],
    }
    #[derive(Deserialize)]
    struct Reply {
        icons: BTreeMap<String, String>,
    }
    let reply: Reply = handle.run_mobile_plugin("appIcons", Args { ids })?;
    Ok(reply.icons)
}

pub fn disconnect<R: Runtime>(handle: &PluginHandle<R>) -> Result<()> {
    Ok(handle.run_mobile_plugin("tunnelDisconnect", ())?)
}

/// Системное окно «Разрешить VPN». Ждёт, пока человек его закроет: вызывать в отдельном потоке.
pub fn grant<R: Runtime>(handle: &PluginHandle<R>) -> bool {
    #[derive(Deserialize)]
    struct Reply {
        granted: bool,
    }
    handle
        .run_mobile_plugin::<Reply>("tunnelGrant", ())
        .is_ok_and(|reply| reply.granted)
}

pub fn allow_background<R: Runtime>(handle: &PluginHandle<R>) {
    let _ = handle.run_mobile_plugin::<()>("allowBackground", ());
}

/// Окно установки новой версии; перед первым обновлением — разрешение для нашего приложения.
pub fn install<R: Runtime>(handle: &PluginHandle<R>, path: &Path) -> Result<Install> {
    #[derive(Serialize)]
    struct Args<'a> {
        path: &'a Path,
    }
    #[derive(Deserialize)]
    struct Reply {
        result: String,
    }
    let reply: Reply = handle.run_mobile_plugin("installPackage", Args { path })?;
    match reply.result.as_str() {
        "ok" => Ok(Install::Started),
        "permission" => Ok(Install::NeedsPermission),
        _ => Err(Error::Service("окно установки не открылось".into())),
    }
}

/// Открывает системный экран: `vpnSettings` или `wifiSettings`.
pub fn settings<R: Runtime>(handle: &PluginHandle<R>, command: &str) -> Result<()> {
    Ok(handle.run_mobile_plugin(command, ())?)
}

/// Состояние туннеля от процесса `:vpn`, пока живо приложение.
pub fn watch<R: Runtime>(handle: &PluginHandle<R>, on_update: impl FnMut(Update) + Send + 'static) {
    #[derive(Deserialize)]
    struct Message {
        status: Status,
        #[serde(default)]
        killed: bool,
        #[serde(default)]
        lockdown: Option<bool>,
        #[serde(default)]
        split: Option<Split>,
        #[serde(default)]
        sites: Option<Split>,
    }
    #[derive(Serialize)]
    struct Args {
        channel: Channel<Value>,
    }
    let on_update = Mutex::new(on_update);
    let channel = Channel::new(move |body| {
        if let InvokeResponseBody::Json(text) = body
            && let Ok(message) = serde_json::from_str::<Message>(&text)
            && let Ok(mut on_update) = on_update.lock()
        {
            on_update(Update {
                status: Some(message.status),
                killed: message.killed,
                lockdown: message.lockdown,
                split: Done {
                    apps: message.split,
                    sites: message.sites,
                },
            });
        }
        Ok(())
    });
    let _ = handle.run_mobile_plugin::<()>("tunnelWatch", Args { channel });
}

// ------------------------------------------------------------ проверка задержек

/// Запускает ядро для проверки в процессе `:probe` (`ProbeService.kt`).
pub fn probe_start<R: Runtime>(
    handle: &PluginHandle<R>,
    items: &[Item],
) -> std::result::Result<ProbeCore, ProbeError> {
    let (port, password) = entrance().map_err(ProbeError::Unavailable)?;
    let entry = Entry {
        platform: Platform::Android,
        port,
        password: &password,
        // Мимо туннеля соединения выводит `VpnService.protect` в самом процессе `:probe`.
        interface: None,
        // Адреса серверов узнаёт `setDns` там же.
        dns: &[],
    };
    let config = probe::build(items, &entry).map_err(|_| ProbeError::Rejected)?;
    launch_probe(handle, &config).map(|()| ProbeCore { port, password })
}

/// Свободный порт на `127.0.0.1` и пароль для входа. Займут порт раньше нас — ядро не запустится.
fn entrance() -> std::result::Result<(u16, Secret<String>), String> {
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|e| format!("случайные числа: {e}"))?;
    let password = random
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let port = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .map_err(|e| format!("порт ({})", e.kind()))?
        .port();
    Ok((port, Secret::new(password)))
}

fn launch_probe<R: Runtime>(
    handle: &PluginHandle<R>,
    config: &Secret<String>,
) -> std::result::Result<(), ProbeError> {
    let unavailable = |why: &str| ProbeError::Unavailable(why.into());
    #[derive(Serialize)]
    struct Args<'a> {
        config: &'a str,
    }
    #[derive(Deserialize)]
    struct Reply {
        result: String,
    }
    let args = Args {
        config: config.expose(),
    };
    let reply: Reply = handle
        .run_mobile_plugin("probeStart", args)
        .map_err(|_| unavailable("плагин не ответил"))?;
    match reply.result.as_str() {
        "ok" => Ok(()),
        "offline" => Err(ProbeError::Offline),
        "rejected" => Err(ProbeError::Rejected),
        _ => Err(unavailable("процесс проверки не запустился")),
    }
}

/// Сверка маршрутов (`abs_core::route`): то же ядро для проверки, но в конфиге нет ни одного
/// сервера, только правила владельца. Журнал ядра — во временном файле приложения.
pub fn route<R: Runtime>(
    handle: &PluginHandle<R>,
    config: &Secret<Value>,
    query: &Query,
    app: &AppConfig,
) -> std::result::Result<Vec<Hit>, ProbeError> {
    let unavailable = |e: Error| ProbeError::Unavailable(e.to_string());
    let (bases, place) = geo(handle).map_err(unavailable)?;
    let (port, password) = entrance().map_err(ProbeError::Unavailable)?;
    let log = place.cache.join("route.log");
    let entry = route::Entry {
        platform: Platform::Android,
        port,
        password: &password,
        log: log.to_str(),
        assets: place.dir.to_str(),
    };
    let source = Secret::new(routing::apply(config.expose(), app));
    let plan = route::build(source.expose(), query, &entry, &bases, &app.geo_aliases)
        .map_err(|_| ProbeError::Rejected)?;
    let _ = std::fs::remove_file(&log);
    let hits = launch_probe(handle, &plan.config).map(|()| {
        let entry = abs_probe::Entry { port, password };
        let read = || std::fs::read_to_string(&log).unwrap_or_default();
        abs_probe::route::ask(&plan, &entry, query, &read)
    });
    probe(handle, "probeStop");
    probe(handle, "probeEnd");
    let _ = std::fs::remove_file(&log);
    hits
}

/// `probeStop` — остановить ядро, `probeEnd` — закрыть процесс.
pub fn probe<R: Runtime>(handle: &PluginHandle<R>, command: &str) {
    let _ = handle.run_mobile_plugin::<()>(command, ());
}
