//! Подключение, выбранный сервер и настройки. Состояние туннеля живёт не здесь, а в службе
//! Windows или в процессе VPN на Android: приложение только просит и показывает.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use abs_core::AppConfig;
use abs_core::apps::{Apps, Choice, Chosen, Done, Mode, Split};
use abs_core::ipc::RequestError;
use abs_core::places::MAX_PLACES;
use abs_core::prepare::Platform;
use abs_core::sites::Sites;
use abs_core::state::{Status, TunnelError, TunnelState};
use abs_core::subscription::BEST_ID;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_abs_vpn::{
    AbsVpnExt, Autostart, Connect, InstalledApp, Labels, Picked, Update, Who,
};
use tauri_plugin_opener::OpenerExt;

use crate::i18n::{self, Lang};
use crate::{Sub, log};

/// Чьи приложения бывают в настройке.
const PLATFORM: Platform = if cfg!(windows) {
    Platform::Windows
} else {
    Platform::Android
};
/// Событие для интерфейса: снимок поменялся.
pub const EVENT: &str = "abs://vpn";
/// Служба Windows упала и вернулась: столько раз подряд включаем VPN заново. Падает снова
/// и снова — дело не в сети, и бесконечные попытки не помогут.
const MAX_RESUMES: u8 = 3;
/// За это время Windows успевает поднять упавшую службу (паузы 1, 3 и 10 секунд).
const SERVICE_RETURNS: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// Цвета интерфейса (`src/design/palettes.css`): у каждой палитры есть светлый и тёмный вид.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Palette {
    Ocean,
    Forest,
    Lilac,
    Amber,
    Rose,
    /// Чёрно-белая. Она же — вместо незнакомой из более новой версии: из-за цвета остальные
    /// настройки сбрасываться не должны.
    #[default]
    #[serde(other)]
    Classic,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Language {
    #[default]
    System,
    Ru,
    En,
}

/// Настройки: то же, что `Settings` в `src/vpn/types.ts`. Секретов здесь нет.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub auto_connect: bool,
    pub kill_switch: bool,
    pub launch_at_startup: bool,
    pub theme: Theme,
    pub palette: Palette,
    /// Кнопка «Обновить подписку» на главной.
    pub refresh_on_home: bool,
    /// Компьютер: список серверов на главной, отдельной вкладки нет.
    pub servers_on_home: bool,
    /// Список серверов одним рядом, быстрые сверху.
    pub sort_by_ping: bool,
    /// Что не показывать в списке серверов: `best`, `lte` и id секций (`src/state/servers.ts`).
    pub hidden_servers: Vec<String>,
    pub language: Language,
    /// Какие приложения идут через VPN.
    pub apps: Apps,
    /// Какие сайты идут через VPN.
    pub sites: Sites,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            // Приложение запускается вместе с Windows, а включать ли VPN, решает человек.
            auto_connect: false,
            kill_switch: false,
            launch_at_startup: true,
            theme: Theme::System,
            palette: Palette::Classic,
            refresh_on_home: false,
            servers_on_home: false,
            sort_by_ping: false,
            hidden_servers: Vec::new(),
            language: Language::System,
            apps: Apps::default(),
            sites: Sites::default(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsPatch {
    auto_connect: Option<bool>,
    kill_switch: Option<bool>,
    launch_at_startup: Option<bool>,
    theme: Option<Theme>,
    palette: Option<Palette>,
    refresh_on_home: Option<bool>,
    servers_on_home: Option<bool>,
    sort_by_ping: Option<bool>,
    hidden_servers: Option<Vec<String>>,
    language: Option<Language>,
    apps: Option<Apps>,
    sites: Option<Sites>,
}

/// Файл `preferences.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Store {
    settings: Settings,
    /// Выбранный сервер; `None` — «Лучшая локация».
    selected_id: Option<String>,
    /// Подсказка «приложение осталось в трее» уже показана.
    tray_hint_shown: bool,
    /// Android: включено «Блокировать соединения без VPN». Помним с последнего включения VPN:
    /// при выключенном система на этот вопрос не отвечает.
    lockdown: bool,
}

/// Ошибки подключения: коды из `VpnErrorCode` в `src/vpn/types.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    Offline,
    ServerDown,
    OtherVpn,
    /// Служба не отвечает или приложение повреждено.
    Service,
    /// Android: нужно разрешение на VPN.
    Permission,
    /// Android: система останавливала VPN, просим снять ограничение батареи.
    Battery,
    /// Сеть просит войти на своей странице.
    Portal,
    /// Интернет закрыт до восстановления VPN: Kill Switch или настройка Android.
    Blocked,
}

impl ErrorCode {
    /// Раздел с текстами ошибки: `home.error.<код>` в локалях.
    pub const fn text_key(self) -> &'static str {
        match self {
            Self::Offline => "home.error.offline",
            Self::ServerDown => "home.error.serverDown",
            Self::OtherVpn => "home.error.otherVpn",
            Self::Service => "home.error.service",
            Self::Permission => "home.error.permission",
            Self::Battery => "home.error.battery",
            Self::Portal => "home.error.portal",
            Self::Blocked => "home.error.blocked",
        }
    }
}

impl From<TunnelError> for ErrorCode {
    fn from(error: TunnelError) -> Self {
        match error {
            TunnelError::Offline => Self::Offline,
            TunnelError::ServerDown => Self::ServerDown,
            TunnelError::OtherVpn => Self::OtherVpn,
            TunnelError::Broken => Self::Service,
            TunnelError::NoPermission => Self::Permission,
            TunnelError::Portal => Self::Portal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connection {
    pub state: &'static str,
    pub since: Option<u64>,
    pub error: Option<ErrorCode>,
    /// Интернет закрыт (`Blocked`), а VPN выключен: почему он не включился.
    pub reason: Option<ErrorCode>,
    /// Какие приложения идут мимо VPN или только через него: то, что стоит на туннеле, а не то,
    /// что выбрано в настройках. `None` — через VPN идут все или он выключен.
    pub apps: Option<Split>,
    /// То же о сайтах.
    pub sites: Option<Split>,
}

/// Что видит интерфейс: часть `Snapshot` из `src/vpn/types.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// Настоящий туннель есть на этой платформе. Нет — интерфейс подключается понарошку.
    supported: bool,
    connection: Connection,
    selected_id: Option<String>,
    settings: Settings,
    /// Android: включено «Блокировать соединения без VPN» (по последнему ответу системы).
    lockdown: bool,
}

/// Действия человека из окна и трея. Выполняются по одному, в том порядке, в каком нажаты:
/// «Отмена» сразу после «Подключить» не должна обогнать подключение.
#[derive(Debug)]
pub enum Command {
    Connect,
    Disconnect,
    /// Подключён или подключается — отключить, иначе подключить (пункт в трее).
    Toggle,
    /// Выбрать сервер; `None` — «Лучшая локация».
    Select(Option<String>),
    Update(SettingsPatch),
    /// Приложение подключается само, если есть ключ: при запуске и когда служба вернулась.
    AutoConnect,
    /// Android: сохранить выбранный сервер для плитки и виджетов, не подключаясь.
    Stage,
    /// Рассказать службе про Kill Switch, выбор приложений и сайтов: она только что запустилась
    /// и настроек не знает.
    SyncService,
    /// «Войти в сеть»: приостановить VPN и открыть страницу входа.
    SignIn,
    /// «Отключить блокировку». Android: открыть настройку, которая её держит.
    ReleaseBlock,
    /// Android: показать системное окно «Разрешить VPN» и подключиться.
    Grant,
    /// Android: человек ответил на окно «Разрешить VPN».
    Granted(bool),
    /// Android: показать системное окно «Разрешить работу в фоне».
    AllowBackground,
    /// «Выход» в трее: отключить VPN и закрыть приложение.
    Quit,
}

/// Что показать в трее.
pub struct Summary {
    pub state: TunnelState,
    /// Ошибка, которую сейчас видно на главной.
    pub error: Option<ErrorCode>,
    /// Название сервера, к которому подключены.
    pub server: Option<String>,
    pub lang: Lang,
}

/// Подключение для отчёта в поддержку.
pub struct Facts {
    /// `None` — служба не отвечает.
    pub state: Option<TunnelState>,
    pub since: Option<u64>,
    pub error: Option<ErrorCode>,
    pub reason: Option<ErrorCode>,
    /// id выбранной локации.
    pub id: String,
    /// Название и id выбранной локации.
    pub server: String,
    pub settings: Settings,
    /// Какие приложения и сайты идут через VPN на самом деле. Пусто — все или VPN выключен.
    pub apps: Option<Split>,
    pub sites: Option<Split>,
}

#[derive(Default)]
struct State {
    store: Store,
    /// Последнее состояние туннеля; `None` — служба недоступна.
    status: Option<Status>,
    /// Ошибка, о которой служба не знает: до неё не дошла команда.
    local_error: Option<ErrorCode>,
    /// Автоподключение при запуске уже отработало.
    auto_done: bool,
    /// Приложение запустил установщик новой версии, а до неё VPN был включён.
    resume: bool,
    /// Человек хочет, чтобы VPN работал. Служба пропала и вернулась — включаем снова.
    want: bool,
    /// Сколько раз подряд включали VPN за вернувшуюся службу.
    resumes: u8,
    /// По последним сведениям от службы, Kill Switch держит интернет закрытым для всего, кроме
    /// VPN. Служба пропала — правила остались.
    guarded: bool,
    /// Сколько раз служба пропадала: отличает одну пропажу от другой.
    losses: u32,
    /// Windows: человек нажал «Подключить», а службы нет. Ждём её и на экране подключаемся.
    /// Число отличает одно ожидание от другого.
    awaiting: Option<u64>,
    awaits: u64,
    /// Android: система останавливала VPN. Показываем просьбу про батарею, пока человек
    /// не ответит на неё или не выключит VPN.
    battery_hint: bool,
    /// Выбор приложений и сайтов, который стоит на туннеле.
    split: Done,
}

pub struct Vpn {
    app: AppHandle,
    sub: Sub,
    config: AppConfig,
    file: PathBuf,
    state: Mutex<State>,
    /// Вызывается после каждого изменения: обновляет трей.
    on_change: Mutex<Option<Box<dyn Fn() + Send>>>,
    commands: Sender<Command>,
    /// Очередь команд до запуска потока, который её разбирает.
    queue: Mutex<Option<Receiver<Command>>>,
}

fn connection(state: &State) -> Connection {
    let status = state.status.as_ref();
    let view = match status.map(|s| s.state) {
        Some(TunnelState::On) => "on",
        // Переподключение для человека выглядит как подключение, таймер идёт дальше.
        Some(TunnelState::Connecting | TunnelState::Reconnecting) => "connecting",
        None if state.awaiting.is_some() => "connecting",
        Some(TunnelState::Off) | None => "off",
    };
    // Закрытый интернет важнее причины, по которой он закрыт: кнопка, которая его возвращает,
    // должна быть на экране всегда. Вход в сеть — ещё важнее: без него VPN не поднимется.
    let cause = state
        .local_error
        .or_else(|| status.and_then(|s| s.error).map(ErrorCode::from));
    let error = status
        .and_then(|s| match s.error {
            Some(TunnelError::Portal) => Some(ErrorCode::Portal),
            _ => s.blocked.then_some(ErrorCode::Blocked),
        })
        .or(cause)
        .or((state.store.lockdown && view == "off").then_some(ErrorCode::Blocked))
        .or(state.battery_hint.then_some(ErrorCode::Battery));
    Connection {
        state: view,
        since: status.and_then(|s| s.since),
        error,
        reason: cause.filter(|_| error == Some(ErrorCode::Blocked) && view == "off"),
        apps: state.split.apps.filter(|_| view != "off"),
        sites: state.split.sites.filter(|_| view != "off"),
    }
}

/// Что сделать после новости от туннеля.
#[derive(Debug, Default, PartialEq, Eq)]
struct Next {
    /// Служба (снова) на связи: рассказать ей про Kill Switch.
    sync: bool,
    /// Подключиться самим.
    connect: bool,
    /// Этого подключения человек ждёт у экрана: он нажал кнопку, пока службы не было.
    human: bool,
    /// Служба пропала, а интернет закрыт её правилами: проверить, вернулась ли.
    lost: bool,
}

/// Запоминает новое состояние туннеля и решает, нужно ли приложению что-то сделать самому.
fn observe(state: &mut State, status: Option<Status>) -> Next {
    let Some(status) = status else {
        let gone = state.status.take().is_some();
        state.losses = state.losses.wrapping_add(u32::from(gone));
        return Next {
            lost: gone && state.guarded,
            ..Next::default()
        };
    };
    let back = state.status.is_none();
    if back && state.local_error == Some(ErrorCode::Service) {
        // Ошибка была о том, что служба не отвечает.
        state.local_error = None;
    }
    state.guarded = status.blocked
        || state.store.settings.kill_switch
            && matches!(status.state, TunnelState::On | TunnelState::Reconnecting);
    let first = !std::mem::replace(&mut state.auto_done, true);
    let awaited = state.awaiting.take().is_some();
    let idle = status.state == TunnelState::Off && status.error.is_none();
    match status.state {
        TunnelState::Off => {
            // Выключили не здесь (уведомление, плитка) или служба сдалась с ошибкой.
            // Служба, которая только что вернулась, о желании человека просто не знает.
            if !(back && idle) {
                state.want = false;
            }
        }
        on_the_way => {
            state.want = true;
            state.local_error = None;
            if on_the_way == TunnelState::On {
                state.resumes = 0;
            }
        }
    }
    let resume = !first && back && state.want && state.resumes < MAX_RESUMES;
    let connect = idle
        && (awaited || resume || (first && (state.store.settings.auto_connect || state.resume)));
    if connect && resume {
        state.resumes += 1;
    }
    state.status = Some(status);
    Next {
        sync: back,
        connect,
        human: awaited,
        lost: false,
    }
}

/// Страница, на которую сеть подменит свою страницу входа: адрес проверки без шифрования.
fn portal_page(probe_url: &str) -> String {
    probe_url.replacen("https://", "http://", 1)
}

/// Настройки с диска. Файла нет — первый запуск, всё по умолчанию. Файл есть, но не читается —
/// настройки по умолчанию, кроме Kill Switch: был ли он включён, неизвестно, а молча снять
/// защиту нельзя. Лишнюю блокировку человек увидит на экране и отключит кнопкой.
fn load(file: std::io::Result<Vec<u8>>) -> Store {
    let bytes = match file {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Store::default(),
        Err(_) => Vec::new(),
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    // Не объект — не наш файл: список serde тоже принял бы за настройки по умолчанию.
    if value.is_object()
        && let Ok(mut store) = Store::deserialize(&value)
    {
        // Служба Windows не примет список, в котором есть лишнее.
        store.settings.apps = store.settings.apps.clean(PLATFORM);
        store.settings.sites = store.settings.sites.clean();
        return store;
    }
    // Не подошло одно поле (файл от другой версии) — саму настройку ещё видно.
    let kill_switch = value
        .pointer("/settings/killSwitch")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(cfg!(windows));
    log::write("настройки не прочитались: взяты обычные");
    Store {
        settings: Settings {
            kill_switch,
            ..Settings::default()
        },
        ..Store::default()
    }
}

/// Пишет файл целиком или никак: выключили питание посреди записи — остаётся прежний.
pub fn replace(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut out = std::fs::File::create(&tmp)?;
    out.write_all(bytes)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&tmp, file)
}

impl Vpn {
    pub fn new(app: AppHandle, sub: Sub, config: AppConfig, dir: PathBuf) -> Arc<Self> {
        let file = dir.join("preferences.json");
        let store = load(std::fs::read(&file));
        let (commands, queue) = mpsc::channel();
        Arc::new(Self {
            app,
            sub,
            config,
            file,
            commands,
            queue: Mutex::new(Some(queue)),
            state: Mutex::new(State {
                store,
                ..State::default()
            }),
            on_change: Mutex::new(None),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn on_change(&self, callback: impl Fn() + Send + 'static) {
        *self
            .on_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(callback));
    }

    fn save(&self, store: &Store) {
        let Ok(text) = serde_json::to_vec_pretty(store) else {
            return;
        };
        if let Err(e) = replace(&self.file, &text) {
            log::write(&format!("настройки не сохранились ({})", e.kind()));
        }
    }

    /// Выбранный сервер, если он ещё есть в подписке; иначе «Лучшая локация».
    fn selected(&self) -> Option<String> {
        let id = self.state().store.selected_id.clone()?;
        self.sub.has_server(&id).then_some(id)
    }

    pub fn view(&self) -> View {
        let selected_id = self.selected();
        let state = self.state();
        View {
            supported: self.app.abs_vpn().tunnel_supported(),
            connection: connection(&state),
            selected_id,
            settings: state.store.settings.clone(),
            lockdown: state.store.lockdown,
        }
    }

    /// Для отчёта в поддержку.
    pub fn facts(&self) -> Facts {
        let id = self.selected();
        let state = self.state();
        let shown = connection(&state);
        // Подключены к одному, а выбран другой — такого быть не должно, поэтому показываем оба id.
        let active = state.status.as_ref().and_then(|s| s.server.clone());
        let title = self
            .server_title(id.as_deref().unwrap_or(BEST_ID), Lang::Ru)
            .unwrap_or_default();
        let mut server = format!("{title} ({})", id.as_deref().unwrap_or(BEST_ID));
        if let Some(active) = active {
            server.push_str(&format!(", подключены к {active}"));
        }
        Facts {
            state: state.status.as_ref().map(|s| s.state),
            since: shown.since,
            error: shown.error,
            reason: shown.reason,
            id: id.unwrap_or_else(|| BEST_ID.into()),
            server,
            settings: state.store.settings.clone(),
            apps: shown.apps,
            sites: shown.sites,
        }
    }

    pub fn lang(&self) -> Lang {
        match self.state().store.settings.language {
            Language::Ru => Lang::Ru,
            Language::En => Lang::En,
            Language::System => Lang::from_system(&self.app.abs_vpn().system_language()),
        }
    }

    /// VPN включён, включается или выключен не человеком: интернет держит Kill Switch.
    pub fn is_active(&self) -> bool {
        let state = self.state();
        state
            .status
            .as_ref()
            .is_some_and(|s| s.state != TunnelState::Off || s.blocked)
    }

    /// Туннель работает: запросы самого приложения идут через него.
    pub fn is_on(&self) -> bool {
        let state = self.state();
        state
            .status
            .as_ref()
            .is_some_and(|s| s.state == TunnelState::On)
    }

    pub fn summary(&self) -> Summary {
        let lang = self.lang();
        let (state, error, id) = {
            let state = self.state();
            let status = state.status.as_ref();
            (
                match status {
                    Some(status) => status.state,
                    None if state.awaiting.is_some() => TunnelState::Connecting,
                    None => TunnelState::Off,
                },
                connection(&state).error,
                status.and_then(|s| s.server.clone()),
            )
        };
        let server = id.and_then(|id| self.server_title(&id, lang));
        Summary {
            state,
            error,
            server,
            lang,
        }
    }

    /// Название сервера для трея, уведомления и плитки.
    fn server_title(&self, id: &str, lang: Lang) -> Option<String> {
        if id == BEST_ID {
            let best = &self.config.best_location;
            return Some(match lang {
                Lang::Ru => best.ru.clone(),
                Lang::En => best.en.clone(),
            });
        }
        self.sub.server_name(id, lang)
    }

    /// Надписи для уведомления, плитки и виджетов Android: те же тексты, что в трее.
    fn labels(&self, id: &str) -> Labels {
        let lang = self.lang();
        let sites = self.state().store.settings.sites.picks();
        let sites = match sites.mode {
            _ if sites.sites.is_empty() => None,
            Mode::Only => Some("android.sites.only"),
            // Все отмеченные сайты идут через свои локации: без VPN нет ни одного.
            Mode::Except if sites.places.len() == sites.sites.len() => None,
            Mode::Except => Some("android.sites.except"),
        };
        let on = i18n::text(lang, "tray.on");
        let server = self.server_title(id, lang);
        Labels {
            on: match &server {
                Some(server) => on.replace("{server}", server),
                None => on.replace(" · {server}", ""),
            },
            server: server.unwrap_or_default(),
            connect: i18n::text(lang, "tray.connect"),
            failed: i18n::text(lang, "android.failed"),
            connecting: i18n::text(lang, "tray.connecting"),
            off: i18n::text(lang, "tray.off"),
            disconnect: i18n::text(lang, "tray.disconnect"),
            channel: i18n::text(lang, "android.channel"),
            except: i18n::text(lang, "android.except"),
            only: i18n::text(lang, "android.only"),
            sites: sites.map(|key| i18n::text(lang, key)).unwrap_or_default(),
        }
    }

    fn changed(&self) {
        let _ = self.app.emit(EVENT, self.view());
        if let Some(callback) = self
            .on_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            callback();
        }
    }

    // ------------------------------------------------------------ команды

    /// Ставит действие в очередь и сразу возвращается. Результат интерфейс увидит в снимке.
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    fn run(&self, command: Command) {
        match command {
            Command::Connect => self.connect(Who::Human, true),
            Command::Disconnect => self.disconnect(),
            Command::Toggle => {
                if connection(&self.state()).state == "off" {
                    self.connect(Who::Human, true);
                } else {
                    self.disconnect();
                }
            }
            Command::Select(id) => self.select(id),
            Command::Update(patch) => self.update_settings(patch),
            Command::AutoConnect => {
                self.sub.ensure_loaded();
                if self.sub.key().is_some() {
                    self.connect(Who::App, false);
                }
            }
            Command::Stage => self.stage(),
            Command::SyncService => {
                let settings = self.state().store.settings.clone();
                if let Err(e) = self.app.abs_vpn().tunnel_kill_switch(settings.kill_switch) {
                    log::write(&format!("Kill Switch: служба не приняла настройку: {e}"));
                }
                // Android помнит выбор сам.
                if cfg!(windows)
                    && let Err(e) = self.app.abs_vpn().tunnel_apps(&self.chosen())
                {
                    log::write(&format!(
                        "выбор приложений: служба не приняла настройку: {e}"
                    ));
                }
            }
            Command::SignIn => self.sign_in(),
            Command::ReleaseBlock => {
                if cfg!(target_os = "android") {
                    // Что человек там сделает, узнаем при следующем включении VPN.
                    let mut state = self.state();
                    state.store.lockdown = false;
                    self.save(&state.store);
                    drop(state);
                    self.app.abs_vpn().vpn_settings();
                    self.changed();
                } else {
                    self.disconnect();
                }
            }
            Command::Grant => self.grant(),
            Command::Granted(true) => self.connect(Who::Human, false),
            Command::Granted(false) => {
                self.state().local_error = Some(ErrorCode::Permission);
                self.changed();
            }
            Command::AllowBackground => {
                self.state().battery_hint = false;
                self.app.abs_vpn().allow_background();
                self.changed();
            }
            Command::Quit => {
                self.disconnect();
                self.unblock_before_exit();
                self.app.exit(0);
            }
        }
    }

    /// Служба упала, а её правила остались: дожидаемся, пока Windows её поднимет, и снимаем их.
    /// Иначе приложение закроется, а интернета не будет.
    fn unblock_before_exit(&self) {
        let stuck = {
            let state = self.state();
            state.guarded && state.status.is_none()
        };
        if !stuck || !cfg!(windows) {
            return;
        }
        let deadline = Instant::now() + SERVICE_RETURNS;
        while Instant::now() < deadline {
            if self.app.abs_vpn().tunnel_disconnect().is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        log::write("служба не вернулась: блокировку снимет перезагрузка");
    }

    /// Служба пропала при закрытом интернете. Не вернулась вовремя — говорим, что делать:
    /// блокировку без неё снимет только перезагрузка.
    fn watch_loss(self: &Arc<Self>) {
        let this = Arc::clone(self);
        let losses = self.state().losses;
        let _ = std::thread::Builder::new()
            .name("vpn-loss".into())
            .spawn(move || {
                std::thread::sleep(SERVICE_RETURNS);
                let mut state = this.state();
                if state.status.is_some() || state.losses != losses {
                    return;
                }
                state.local_error = Some(ErrorCode::Service);
                drop(state);
                log::write("служба не вернулась, интернет закрыт её правилами");
                this.changed();
            });
    }

    /// Сеть просит войти на своей странице: приостанавливаем VPN и открываем эту страницу.
    /// После входа служба включит VPN сама.
    fn sign_in(&self) {
        if let Err(e) = self.app.abs_vpn().tunnel_sign_in() {
            log::write(&format!("вход в сеть: {e}"));
            return;
        }
        if cfg!(windows) {
            let page = portal_page(&self.config.probe.url);
            if let Err(e) = self.app.opener().open_url(page, None::<&str>) {
                log::write(&format!("вход в сеть: страница не открылась: {e}"));
            }
        }
    }

    /// Android: системное окно «Разрешить VPN». Окно ждёт ответа человека, поэтому в отдельном
    /// потоке: «Отключить» и остальные команды его не ждут.
    fn grant(&self) {
        let app = self.app.clone();
        std::thread::spawn(move || {
            let granted = app.abs_vpn().tunnel_grant();
            if let Some(vpn) = app.try_state::<Arc<Self>>() {
                vpn.send(Command::Granted(granted));
            }
        });
    }

    /// Подключиться к выбранному серверу. Результат приходит от службы отдельно.
    ///
    /// `ask` — если Android ещё не дал разрешение на VPN, сразу показываем системное окно.
    /// Плашка «Нужно разрешение» — только после отказа и когда приложение подключается само
    /// (окно без нажатия пугает).
    fn connect(&self, who: Who, ask: bool) {
        self.sub.ensure_loaded();
        let id = self.selected().unwrap_or_else(|| BEST_ID.to_string());
        let Some(config) = self.sub.server_config(&id) else {
            // Серверов нет: подключаться не к чему, кнопка на главной ведёт к обновлению подписки.
            return;
        };
        self.state().local_error = None;
        log::write(&format!("подключение: сервер {id}"));
        if cfg!(windows) && self.state().status.is_none() {
            self.await_service();
            return;
        }
        let kill_switch = self.state().store.settings.kill_switch;
        if let Err(e) = self.app.abs_vpn().tunnel_kill_switch(kill_switch) {
            log::write(&format!("Kill Switch: служба не приняла настройку: {e}"));
            if kill_switch {
                // Без обещанной защиты не подключаемся.
                self.state().local_error = Some(ErrorCode::Service);
                self.changed();
                return;
            }
        }
        let chosen = self.chosen();
        if !self.apply_choice(&chosen) {
            return;
        }
        let labels = self.labels(&id);
        let started =
            self.app
                .abs_vpn()
                .tunnel_connect(&id, config, &self.config, &labels, &chosen, who);
        let error = match started {
            Ok(Connect::Started) => None,
            Ok(Connect::Refused(RequestError::BadConfig | RequestError::BadServer)) => {
                Some(ErrorCode::ServerDown)
            }
            Ok(Connect::Refused(_)) => Some(ErrorCode::Service),
            Ok(Connect::NeedsPermission) if ask => {
                self.grant();
                None
            }
            Ok(Connect::NeedsPermission) => Some(ErrorCode::Permission),
            Err(e) => {
                log::write(&format!("подключение не началось: {e}"));
                Some(ErrorCode::Service)
            }
        };
        {
            let mut state = self.state();
            state.local_error = error;
            state.want |= error.is_none();
        }
        self.changed();
    }

    /// Windows: службы нет. Раньше приложение сразу советовало перезагрузить компьютер, хотя
    /// упавшую службу Windows поднимает сама за несколько секунд, а остановленную можно запустить.
    /// Вернётся — `observe` подключится сам.
    fn await_service(&self) {
        let ticket = {
            let mut state = self.state();
            state.awaits += 1;
            state.awaiting = Some(state.awaits);
            state.awaits
        };
        self.changed();
        match self.app.abs_vpn().start_service() {
            Ok(true) => log::write("служба была остановлена: запускаем её"),
            Ok(false) => log::write("служба не отвечает: ждём её"),
            Err(e) => log::write(&format!("служба не запустилась: {e}")),
        }
        let app = self.app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(SERVICE_RETURNS);
            let Some(vpn) = app.try_state::<Arc<Self>>() else {
                return;
            };
            let mut state = vpn.state();
            if state.awaiting != Some(ticket) {
                return;
            }
            state.awaiting = None;
            state.local_error = Some(ErrorCode::Service);
            drop(state);
            log::write("служба так и не ответила");
            vpn.changed();
        });
    }

    fn disconnect(&self) {
        {
            let mut state = self.state();
            state.awaiting = None;
            state.want = false;
            state.local_error = None;
            state.battery_hint = false;
        }
        if self.state().status.is_some() {
            log::write("отключение");
            if let Err(e) = self.app.abs_vpn().tunnel_disconnect() {
                log::write(&format!("команда «отключить» не дошла: {e}"));
            }
        }
        self.changed();
    }

    /// Выбрать сервер; `None` — «Лучшая локация». При включённом VPN переподключает сразу.
    fn select(&self, id: Option<String>) {
        self.sub.ensure_loaded();
        let id = id.filter(|id| self.sub.has_server(id));
        let active = {
            let mut state = self.state();
            if state.store.selected_id == id {
                return;
            }
            state.store.selected_id = id;
            self.save(&state.store);
            // Интернет закрыт, потому что прежняя локация не ответила: другую выбирают,
            // чтобы подключиться.
            let blocked = state.status.as_ref().is_some_and(|s| s.blocked);
            connection(&state).state != "off" || blocked
        };
        self.changed();
        if active {
            self.connect(Who::Human, false);
        } else {
            self.stage();
        }
    }

    /// Поменялись сервер, язык или подписка. VPN с ними ещё не работает, но следующий запуск ядра
    /// должен взять свежее.
    ///
    /// Android: плитка, виджеты и сама система включают VPN без приложения, из сохранённого
    /// запуска, поэтому сохраняем его заново. Windows: служба держит элементы подписки для своих
    /// локаций, главный она получит при подключении. Связь ни там, ни там не прерывается.
    fn stage(&self) {
        // Подготовка читает геобазы целиком: дождёмся новой подписки и сделаем один раз.
        if self.sub.refreshing() {
            return;
        }
        let chosen = self.chosen();
        if cfg!(target_os = "android") {
            let id = self.staged_id();
            // Сервер, с которым работает VPN, из подписки пропал: прежний запуск ещё пригодится.
            if self.sub.has_config(&id) {
                self.stage_as(&id, &chosen);
            }
        } else if !chosen.choice.servers().is_empty()
            && self.state().status.is_some()
            && let Err(e) = self.app.abs_vpn().tunnel_apps(&chosen)
        {
            log::write(&format!("новые серверы локаций служба не приняла: {e}"));
        }
    }

    /// Чей запуск сохранять: сервера, с которым VPN работает, а если он выключен — выбранного.
    fn staged_id(&self) -> String {
        let active = {
            let state = self.state();
            let on = connection(&state).state != "off";
            let status = state.status.as_ref().filter(|_| on);
            status.and_then(|status| status.server.clone())
        };
        let selected = || self.selected().unwrap_or_else(|| BEST_ID.to_string());
        active.unwrap_or_else(selected)
    }

    /// Android: сохраняет запуск с этим сервером. `false` — не вышло.
    fn stage_as(&self, id: &str, chosen: &Chosen) -> bool {
        let Some(config) = self.sub.server_config(id) else {
            return false;
        };
        let labels = self.labels(id);
        let saved = self
            .app
            .abs_vpn()
            .tunnel_stage(id, &config, &self.config, &labels, chosen);
        saved
            .inspect_err(|e| {
                log::write(&format!("сервер для плитки и виджетов не сохранился: {e}"));
            })
            .is_ok()
    }

    /// Выбор приложений и сайтов вместе с элементами подписки для их локаций.
    fn chosen(&self) -> Chosen {
        let choice = {
            let state = self.state();
            let settings = &state.store.settings;
            Choice {
                sites: settings.sites.picks(),
                ..settings.apps.choice()
            }
        };
        let ids = choice.servers();
        if !ids.is_empty() {
            self.sub.ensure_loaded();
        }
        // Лишнее — как пропавшее из подписки: идёт через главный сервер. Те же восемь, по алфавиту,
        // берёт интерфейс (`livePlaces` в src/state/choice.ts) и об остальных говорит.
        let servers = ids
            .into_iter()
            .filter_map(|id| Some((id.to_string(), self.sub.server_config(id)?)))
            .take(MAX_PLACES)
            .collect();
        Chosen { choice, servers }
    }

    /// Android: предложить поставить виджет на рабочий стол.
    pub fn pin_widget(&self, kind: &str) -> bool {
        self.app.abs_vpn().pin_widget(kind)
    }

    fn update_settings(&self, patch: SettingsPatch) {
        let (kill_switch, startup) = (patch.kill_switch, patch.launch_at_startup);
        let language = patch.language.is_some();
        let old = {
            let settings = &self.state().store.settings;
            (settings.apps.clone(), settings.sites.clone())
        };
        let choice = patch.apps.is_some() || patch.sites.is_some();
        {
            let mut state = self.state();
            let settings = &mut state.store.settings;
            if let Some(v) = patch.auto_connect {
                settings.auto_connect = v;
            }
            if let Some(v) = patch.kill_switch {
                settings.kill_switch = v;
            }
            if let Some(v) = patch.launch_at_startup {
                settings.launch_at_startup = v;
            }
            if let Some(v) = patch.theme {
                settings.theme = v;
            }
            if let Some(v) = patch.palette {
                settings.palette = v;
            }
            if let Some(v) = patch.refresh_on_home {
                settings.refresh_on_home = v;
            }
            if let Some(v) = patch.servers_on_home {
                settings.servers_on_home = v;
            }
            if let Some(v) = patch.sort_by_ping {
                settings.sort_by_ping = v;
            }
            if let Some(v) = patch.hidden_servers {
                settings.hidden_servers = v;
            }
            if let Some(v) = patch.language {
                settings.language = v;
            }
            if let Some(v) = patch.apps {
                settings.apps = v.clean(PLATFORM);
            }
            if let Some(v) = patch.sites {
                settings.sites = v.clean();
            }
            self.save(&state.store);
        }
        self.changed();
        if language {
            self.stage();
        }
        // Служба Windows не отвечает: выбор она получит, когда вернётся.
        if choice && !(cfg!(windows) && self.state().status.is_none()) {
            // Прежний выбор тоже отдаём: служба сверит его с туннелем. Приложение могли поставить
            // заново, а совпало — она ничего не делает.
            let chosen = self.chosen();
            let moved = {
                let now = (&chosen.choice.places, &chosen.choice.sites);
                now != (&old.0.choice().places, &old.1.picks())
            };
            if !(self.stage_choice(&chosen, moved) && self.apply_choice(&chosen)) {
                // Экран не должен обещать того, чего нет.
                let mut state = self.state();
                (state.store.settings.apps, state.store.settings.sites) = old;
                self.save(&state.store);
                drop(state);
                // Иначе плитка включила бы VPN с выбором, который отменён.
                self.stage_choice(&self.chosen(), moved);
                self.changed();
            }
        }
        if let Some(on) = kill_switch
            // Служба не отвечает: настройку она получит, когда вернётся.
            && self.state().status.is_some()
            && let Err(e) = self.app.abs_vpn().tunnel_kill_switch(on)
        {
            log::write(&format!("Kill Switch: служба не приняла настройку: {e}"));
            // Переключатель не должен обещать того, чего нет.
            let mut state = self.state();
            state.store.settings.kill_switch = !on;
            state.local_error = Some(ErrorCode::Service);
            self.save(&state.store);
            drop(state);
            self.changed();
        }
        if let Some(on) = startup
            && let Err(e) = self.app.abs_vpn().set_autostart(on, true)
        {
            log::write(&e.to_string());
            // Переключатель показывает то, что есть на самом деле.
            let mut state = self.state();
            state.store.settings.launch_at_startup = !on;
            self.save(&state.store);
            drop(state);
            self.changed();
        }
    }

    /// Android: сайты и локации — часть сохранённого запуска, и работающий VPN берёт их оттуда.
    /// `moved` — они изменились: ради одних приложений запуск не трогаем.
    fn stage_choice(&self, chosen: &Chosen, moved: bool) -> bool {
        if !cfg!(target_os = "android") || !moved {
            return true;
        }
        self.sub.ensure_loaded();
        let id = self.staged_id();
        // Серверов ещё нет или этот пропал из подписки: выбор подействует со следующего включения,
        // а запуск сохранит `stage`, когда придёт подписка.
        !self.sub.has_config(&id) || self.stage_as(&id, chosen)
    }

    /// Отдаёт выбор приложений и сайтов туннелю. `false` — не записался: тогда туннель живёт
    /// с прошлым, и то, чему нужен VPN, пошло бы мимо. Человек должен об этом узнать.
    fn apply_choice(&self, chosen: &Chosen) -> bool {
        let Err(e) = self.app.abs_vpn().tunnel_apps(chosen) else {
            return true;
        };
        log::write(&format!("выбор приложений и сайтов не сохранился: {e}"));
        self.state().local_error = Some(ErrorCode::Service);
        self.changed();
        false
    }

    /// Приложения для экрана «Приложения». Удалённые из выбора не убираем: отключённые
    /// и убранные в архив Android тоже прячет, а когда они вернутся, выбор должен действовать.
    pub fn installed_apps(&self) -> Option<Vec<InstalledApp>> {
        let apps = self.state().store.settings.apps.clone();
        self.app
            .abs_vpn()
            .installed_apps(&apps)
            .inspect_err(|e| log::write(&format!("список приложений не прочитался: {e}")))
            .ok()
    }

    /// Windows: окно «Открыть» для приложения, которого нет в списке. Ждёт человека.
    pub fn pick_app(&self, owner: isize) -> Picked {
        let lang = self.lang();
        self.app
            .abs_vpn()
            .pick_app(
                owner,
                &i18n::text(lang, "apps.add.dialog"),
                &i18n::text(lang, "apps.add.files"),
            )
            .inspect_err(|e| log::write(&format!("приложение не добавилось: {e}")))
            .unwrap_or(Picked::Cancelled)
    }

    /// Значки приложений: id → картинка `data:`.
    pub fn app_icons(&self, ids: &[String]) -> BTreeMap<String, String> {
        self.app.abs_vpn().app_icons(ids).unwrap_or_default()
    }

    /// Автозапуск можно выключить и в диспетчере задач: переключатель в настройках показывает
    /// то, что есть на самом деле.
    fn sync_autostart(&self) {
        let wanted = self.state().store.settings.launch_at_startup;
        let real = match (wanted, self.app.abs_vpn().autostart()) {
            (true, Autostart::TurnedOff) => false,
            // Выключенный здесь автозапуск не оставляет записи: значит, её включили там.
            (false, Autostart::On) => true,
            (true, _) => {
                // Заново при каждом запуске: приложение могли переставить в другую папку.
                if let Err(e) = self.app.abs_vpn().set_autostart(true, false) {
                    log::write(&e.to_string());
                }
                return;
            }
            (false, _) => return,
        };
        let mut state = self.state();
        state.store.settings.launch_at_startup = real;
        self.save(&state.store);
    }

    /// Первый раз, когда окно спрятали в трей: `true` — нужно показать подсказку.
    pub fn take_tray_hint(&self) -> bool {
        let mut state = self.state();
        if state.store.tray_hint_shown {
            return false;
        }
        state.store.tray_hint_shown = true;
        self.save(&state.store);
        true
    }

    // ------------------------------------------------------------ состояние туннеля

    fn on_update(self: &Arc<Self>, update: Update) {
        let next = {
            let mut state = self.state();
            state.battery_hint |= update.killed;
            state.split = update.split;
            if let Some(lockdown) = update.lockdown
                && state.store.lockdown != lockdown
            {
                state.store.lockdown = lockdown;
                self.save(&state.store);
            }
            observe(&mut state, update.status)
        };
        self.changed();
        if next.lost && cfg!(windows) {
            self.watch_loss();
        }
        if next.sync {
            self.send(Command::SyncService);
        }
        if next.connect {
            self.send(if next.human {
                Command::Connect
            } else {
                Command::AutoConnect
            });
        }
    }

    /// Подключиться при запуске, даже если автоподключение выключено: VPN выключило обновление.
    /// Вызывать до `start`.
    pub fn resume(&self) {
        self.state().resume = true;
    }

    /// Начинает разбирать команды и следить за туннелем: состояние видно и после
    /// перезапуска приложения.
    pub fn start(self: &Arc<Self>) {
        if cfg!(windows) {
            self.sync_autostart();
        }
        let queue = self
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(queue) = queue {
            let this = Arc::clone(self);
            let _ = std::thread::Builder::new()
                .name("vpn-commands".into())
                .spawn(move || {
                    for command in queue {
                        this.run(command);
                    }
                });
        }
        let this = Arc::clone(self);
        self.app
            .abs_vpn()
            .tunnel_watch(move |update| this.on_update(update));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: TunnelState, error: Option<TunnelError>) -> Status {
        Status {
            state,
            since: Some(5),
            server: Some("best".into()),
            error,
            blocked: false,
            split: None,
            sites: None,
            revision: 1,
        }
    }

    fn blocked(state: TunnelState, error: Option<TunnelError>) -> Status {
        Status {
            blocked: true,
            ..status(state, error)
        }
    }

    #[test]
    fn closed_internet_explains_why_the_vpn_is_off() {
        let mut state = State {
            status: Some(blocked(TunnelState::Off, Some(TunnelError::OtherVpn))),
            ..State::default()
        };
        assert_eq!(connection(&state).reason, Some(ErrorCode::OtherVpn));
        state.status = Some(blocked(TunnelState::Off, None));
        assert_eq!(connection(&state).reason, None);
        // Пока подключаемся, объяснять нечего; без блокировки причина и есть ошибка.
        state.status = Some(blocked(
            TunnelState::Reconnecting,
            Some(TunnelError::Offline),
        ));
        assert_eq!(connection(&state).reason, None);
        state.status = Some(status(TunnelState::Off, Some(TunnelError::ServerDown)));
        assert_eq!(connection(&state).error, Some(ErrorCode::ServerDown));
        assert_eq!(connection(&state).reason, None);
    }

    /// Служба упала и оставила правила: если она не вернётся, человек должен об этом узнать.
    #[test]
    fn lost_service_is_watched_only_when_the_internet_is_closed() {
        let mut state = State::default();
        state.store.settings.kill_switch = true;
        observe(&mut state, Some(status(TunnelState::On, None)));
        assert!(observe(&mut state, None).lost);
        assert!(
            !observe(&mut state, None).lost,
            "об одной пропаже — один раз"
        );
        // Не дождались и показали ошибку; вернулась — ошибки больше нет.
        state.local_error = Some(ErrorCode::Service);
        observe(&mut state, Some(blocked(TunnelState::Off, None)));
        assert_eq!(state.local_error, None);
        assert!(observe(&mut state, None).lost, "блокировка ещё стоит");
        observe(&mut state, Some(status(TunnelState::Off, None)));
        assert!(!observe(&mut state, None).lost);
        state.store.settings.kill_switch = false;
        observe(&mut state, Some(status(TunnelState::On, None)));
        assert!(!observe(&mut state, None).lost);
    }

    /// Нажали «Подключить», а служба как раз перезапускается: ждём её, а не пугаем перезагрузкой.
    #[test]
    fn a_missing_service_is_awaited() {
        let mut state = State::default();
        observe(&mut state, Some(status(TunnelState::Off, None)));
        observe(&mut state, None);
        assert_eq!(connection(&state).state, "off");
        state.awaiting = Some(1);
        assert_eq!(connection(&state).state, "connecting");
        assert!(observe(&mut state, None) == Next::default());
        let next = observe(&mut state, Some(status(TunnelState::Off, None)));
        assert!(next.connect && next.human);
        assert_eq!(state.awaiting, None);
        // Второй раз сам не подключается.
        observe(&mut state, None);
        assert!(!observe(&mut state, Some(status(TunnelState::Off, None))).connect);
        // Служба вернулась, а VPN уже включается: второй команды не нужно.
        observe(&mut state, None);
        state.awaiting = Some(2);
        assert!(!observe(&mut state, Some(status(TunnelState::Connecting, None))).connect);
    }

    #[test]
    fn closed_internet_is_always_on_screen() {
        let mut state = State::default();
        for (status, expected) in [
            (blocked(TunnelState::Off, None), ErrorCode::Blocked),
            (
                blocked(TunnelState::Off, Some(TunnelError::ServerDown)),
                ErrorCode::Blocked,
            ),
            (blocked(TunnelState::Reconnecting, None), ErrorCode::Blocked),
            // Без входа в сеть VPN не поднимется: сначала это.
            (
                blocked(TunnelState::Reconnecting, Some(TunnelError::Portal)),
                ErrorCode::Portal,
            ),
        ] {
            state.status = Some(status);
            state.local_error = Some(ErrorCode::Service);
            assert_eq!(connection(&state).error, Some(expected));
        }
        // Android: «Блокировать соединения без VPN» мешает, только пока VPN выключен.
        state = State::default();
        state.store.lockdown = true;
        state.status = Some(status(TunnelState::On, None));
        assert_eq!(connection(&state).error, None);
        state.status = Some(status(TunnelState::Off, None));
        assert_eq!(connection(&state).error, Some(ErrorCode::Blocked));
        state.status = Some(status(TunnelState::Off, Some(TunnelError::ServerDown)));
        assert_eq!(connection(&state).error, Some(ErrorCode::ServerDown));
    }

    #[test]
    fn connects_itself_at_start_and_after_the_service_came_back() {
        let off = || Some(status(TunnelState::Off, None));
        let on = || Some(status(TunnelState::On, None));
        let next = |sync, connect| Next {
            sync,
            connect,
            human: false,
            lost: false,
        };
        let mut state = State::default();
        state.store.settings.auto_connect = true;
        // Запуск приложения: служба ответила в первый раз.
        assert_eq!(observe(&mut state, None), next(false, false));
        assert_eq!(observe(&mut state, off()), next(true, true));
        assert_eq!(observe(&mut state, off()), next(false, false));
        assert_eq!(observe(&mut state, on()), next(false, false));
        // Служба упала при включённом VPN: включаем снова, но не бесконечно.
        for i in 0..MAX_RESUMES + 2 {
            assert_eq!(observe(&mut state, None), next(false, false));
            assert_eq!(observe(&mut state, off()), next(true, i < MAX_RESUMES));
        }
        // Получилось — счёт заново.
        observe(&mut state, on());
        observe(&mut state, None);
        assert_eq!(observe(&mut state, off()), next(true, true));

        // VPN выключен человеком: служба вернулась, а подключаться незачем.
        observe(&mut state, on());
        observe(&mut state, off());
        observe(&mut state, None);
        assert_eq!(observe(&mut state, off()), next(true, false));
        // Служба вернулась уже с включённым VPN: пропадало только соединение с ней.
        observe(&mut state, None);
        assert_eq!(observe(&mut state, on()), next(true, false));

        // Автоподключение выключено, как после установки.
        let mut state = State::default();
        assert_eq!(observe(&mut state, off()), next(true, false));
    }

    /// На экране — то, что стоит на туннеле, и только пока он есть.
    #[test]
    fn chosen_apps_are_shown_while_the_tunnel_is_up() {
        let split = Split {
            mode: Mode::Only,
            count: 3,
            placed: 1,
        };
        let mut state = State {
            split: Done {
                apps: Some(split),
                sites: Some(split),
            },
            ..State::default()
        };
        assert_eq!(connection(&state).apps, None);
        state.status = Some(status(TunnelState::On, None));
        assert_eq!(connection(&state).apps, Some(split));
        assert_eq!(connection(&state).sites, Some(split));
        state.status = Some(status(TunnelState::Off, None));
        assert_eq!(connection(&state).apps, None);
    }

    #[test]
    fn sign_in_page_is_not_encrypted() {
        assert_eq!(
            portal_page("https://www.gstatic.com/generate_204"),
            "http://www.gstatic.com/generate_204"
        );
    }

    #[test]
    fn connection_view() {
        let mut state = State::default();
        assert_eq!(connection(&state).state, "off");
        state.status = Some(status(TunnelState::Reconnecting, None));
        let view = connection(&state);
        assert_eq!((view.state, view.since), ("connecting", Some(5)));
        state.status = Some(status(TunnelState::On, None));
        assert_eq!(connection(&state).state, "on");
        state.status = Some(status(TunnelState::Off, Some(TunnelError::Broken)));
        assert_eq!(connection(&state).error, Some(ErrorCode::Service));
        state.status = Some(status(TunnelState::Off, Some(TunnelError::OtherVpn)));
        assert_eq!(connection(&state).error, Some(ErrorCode::OtherVpn));
        // Служба не ответила на команду: показываем это, а не старую ошибку.
        state.local_error = Some(ErrorCode::Service);
        assert_eq!(connection(&state).error, Some(ErrorCode::Service));
        // Android: нет разрешения на VPN.
        state.local_error = None;
        state.status = Some(status(TunnelState::Off, Some(TunnelError::NoPermission)));
        assert_eq!(connection(&state).error, Some(ErrorCode::Permission));
        // Просьба про батарею видна и при включённом VPN, но не заслоняет ошибку.
        state.battery_hint = true;
        assert_eq!(connection(&state).error, Some(ErrorCode::Permission));
        state.status = Some(status(TunnelState::On, None));
        assert_eq!(connection(&state).error, Some(ErrorCode::Battery));
    }

    /// Испорченный файл настроек не должен молча выключить Kill Switch.
    #[test]
    fn broken_settings_keep_the_kill_switch() {
        let read = |text: &str| load(Ok(text.as_bytes().to_vec())).settings;
        // Первый запуск: файла нет.
        let missing = load(Err(std::io::ErrorKind::NotFound.into())).settings;
        assert_eq!(missing, Settings::default());
        // Файл обрезан, пуст или заблокирован: что там было, неизвестно.
        for text in ["", "{\"settings\":{\"killSw", "\0\0\0\0", "[]"] {
            assert_eq!(read(text).kill_switch, cfg!(windows), "{text:?}");
        }
        let locked = load(Err(std::io::ErrorKind::PermissionDenied.into())).settings;
        assert_eq!(locked.kill_switch, cfg!(windows));
        // Незнакомая тема из другой версии: сама настройка видна.
        for on in [true, false] {
            let text = format!(r#"{{"settings":{{"theme":"sepia","killSwitch":{on}}}}}"#);
            assert_eq!(read(&text).kill_switch, on);
        }
    }

    #[test]
    fn settings_are_written_whole() {
        let dir = std::env::temp_dir().join(format!("abs-settings-{}", std::process::id()));
        let file = dir.join("preferences.json");
        let mut store = Store::default();
        for on in [true, false, true] {
            store.settings.kill_switch = on;
            let text = serde_json::to_vec_pretty(&store).unwrap_or_default();
            assert!(replace(&file, &text).is_ok());
            assert_eq!(load(std::fs::read(&file)).settings.kill_switch, on);
        }
        assert!(!dir.join("preferences.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_file_is_forgiving() {
        let store: Store =
            serde_json::from_str(r#"{"settings":{"theme":"dark"},"extra":1}"#).unwrap_or_default();
        assert_eq!(store.settings.theme, Theme::Dark);
        // Сама программа запускается с Windows, а VPN не включает, пока не попросят.
        assert!(store.settings.launch_at_startup && !store.settings.auto_connect);
        assert!(!store.settings.kill_switch);
        // Файл 1.0.0: выбор человека остаётся, новых настроек в нём нет.
        let old = r#"{"settings":{"autoConnect":true,"killSwitch":true,"launchAtStartup":false,"theme":"dark","language":"ru","apps":{"mode":"except","except":[],"only":[]}},"selectedId":"s1"}"#;
        let old = load(Ok(old.into()));
        assert!(old.settings.auto_connect && old.settings.kill_switch);
        assert_eq!(old.selected_id.as_deref(), Some("s1"));
        assert_eq!(old.settings.palette, Palette::Classic);
        assert!(old.settings.hidden_servers.is_empty() && !old.settings.servers_on_home);
        // Палитра из более новой версии остальных настроек не сбрасывает.
        let newer = load(Ok(
            r#"{"settings":{"palette":"neon","autoConnect":true}}"#.into()
        ));
        assert_eq!(newer.settings.palette, Palette::Classic);
        assert!(newer.settings.auto_connect);
        assert_eq!(store.selected_id, None);
        let text = serde_json::to_string(&Settings::default()).unwrap_or_default();
        assert!(text.contains(r#""autoConnect":false"#) && text.contains(r#""language":"system""#));
        assert!(text.contains(r#""palette":"classic""#) && text.contains(r#""hiddenServers":[]"#));
        let look = r#"{"palette":"ocean","refreshOnHome":true,"serversOnHome":true,"sortByPing":true,"hiddenServers":["lte"]}"#;
        let look: SettingsPatch = serde_json::from_str(look).unwrap_or_default();
        assert_eq!(look.palette, Some(Palette::Ocean));
        assert_eq!(
            look.hidden_servers.as_deref(),
            Some(&["lte".to_string()][..])
        );
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"theme":"light"}"#).is_ok());
        assert!(serde_json::from_str::<SettingsPatch>(r#"{"path":"x"}"#).is_err());
        // Выбор приложений: в файле прошлой версии его нет, из интерфейса приходит целиком.
        assert_eq!(store.settings.apps, Apps::default());
        let patch: SettingsPatch = serde_json::from_str(
            r#"{"apps":{"mode":"only","except":[],"only":["org.messenger"]}}"#,
        )
        .unwrap_or_default();
        assert_eq!(
            patch.apps.map(|apps| apps.choice().rules()).as_deref(),
            Some("only\norg.messenger")
        );
        // Лишнее из испорченного файла туннелю не отдаём.
        let text = r#"{"settings":{"apps":{"except":["ru.bank","D:\\Steam\\","C:\\"]}}}"#;
        let except = load(Ok(text.into())).settings.apps.except;
        let own = if cfg!(windows) {
            r"D:\Steam\"
        } else {
            "ru.bank"
        };
        assert_eq!(except.into_iter().collect::<Vec<_>>(), [own]);
    }
}
