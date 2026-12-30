//! Ключ и подписка: проверка, загрузка, хранение, обновление по расписанию.
//!
//! Ключ, id устройства и ответ панели лежат на диске зашифрованными (`AbsVpn::seal`).
//! Интерфейс получает только снимок без секретов (`View`): маску ключа и список серверов.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use abs_core::AppConfig;
use abs_core::Secret;
use abs_core::country::english_name;
use abs_core::key::{self, Key, KeyError};
use abs_core::subscription::{
    Info, Limit, Parsed, ResponseError, ServerList, parse_body, parse_response,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime};
use tauri_plugin_abs_vpn::AbsVpnExt;

use crate::http::{self, FetchError};
use crate::i18n::Lang;
use crate::log;
use crate::notices::Notices;

/// Событие для интерфейса: снимок поменялся.
pub const EVENT: &str = "abs://subscription";

/// Подписка не скачалась ни с одного домена: не чаще этого спрашиваем, не сменились ли они.
const ASK_AGAIN: Duration = Duration::from_secs(60);

/// Повтор после неудачного обновления.
const RETRY: Duration = Duration::from_secs(15 * 60);

/// Ошибки проверки ключа: те же коды, что `KeyErrorCode` в `src/vpn/types.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyErrorCode {
    Invalid,
    NotFound,
    Offline,
    Devices,
    Unavailable,
}

/// Что видит интерфейс. Повторяет часть `Snapshot` из `src/vpn/types.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    key: Option<MaskedKey>,
    subscription: Option<SubscriptionView>,
    list: ListView,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaskedKey {
    masked: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionView {
    expires_at: Option<u64>,
    updated_at: u64,
    traffic_refill_at: Option<u64>,
    /// `traffic` или `devices`; закончившийся срок интерфейс видит по `expires_at`.
    limit: Option<Limit>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ListView {
    status: &'static str,
    refreshing: bool,
    #[serde(flatten)]
    servers: ServerList,
}

impl KeyErrorCode {
    /// Домены ответили по-разному: говорим человеку то, что знаем точнее.
    fn weight(self) -> u8 {
        match self {
            Self::Offline => 0,
            Self::Unavailable => 1,
            Self::Invalid | Self::Devices => 2,
            Self::NotFound => 3,
        }
    }
}

/// Ключ и id устройства: файл `key.bin`.
#[derive(Serialize, Deserialize)]
struct KeyFile {
    key: Key,
    hwid: String,
}

/// Последний удачный ответ панели: файл `subscription.bin`.
#[derive(Serialize, Deserialize)]
struct SubscriptionFile {
    body: Secret<String>,
    info: Info,
    fetched_at: u64,
}

struct Current {
    file: SubscriptionFile,
    parsed: Parsed,
}

#[derive(Default)]
struct State {
    loaded: bool,
    key: Option<Key>,
    hwid: Option<String>,
    current: Option<Current>,
    refreshing: bool,
    /// Меняется при смене ключа: обновление по старому ключу не перезапишет новый.
    generation: u64,
    /// Последняя попытка обновления, мс.
    attempted_at: u64,
    /// Последняя попытка не удалась. Если сохранённой подписки нет, вместо вечной загрузки
    /// интерфейс покажет пустой список с кнопкой «Обновить».
    failed: bool,
}

pub struct Subscription<R: Runtime> {
    app: AppHandle<R>,
    config: AppConfig,
    /// Действующие домены подписки.
    notices: Arc<Notices>,
    dir: PathBuf,
    state: Mutex<State>,
    /// Не даёт двум потокам загружать файлы одновременно.
    loading: Mutex<()>,
    /// Держится на всё «проверка generation → запись файлов → обновление state»:
    /// ключ и подписка на диске и в памяти всегда от одного ключа.
    writing: Mutex<()>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl<R: Runtime> Subscription<R> {
    pub fn new(
        app: AppHandle<R>,
        config: AppConfig,
        notices: Arc<Notices>,
        dir: PathBuf,
    ) -> Arc<Self> {
        Arc::new(Self {
            app,
            config,
            notices,
            dir,
            state: Mutex::new(State::default()),
            loading: Mutex::new(()),
            writing: Mutex::new(()),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Отравленный мьютекс значит, что поток упал посреди обновления; данные всё равно целые.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // ------------------------------------------------------------ файлы

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn read_sealed<T: for<'de> Deserialize<'de>>(&self, name: &str) -> Option<T> {
        let bytes = std::fs::read(self.path(name)).ok()?;
        let plain = match self.app.abs_vpn().open(&bytes) {
            Ok(p) => p,
            Err(e) if e.is_permanent() => {
                // Например, восстановили резервную копию на другом устройстве: ключа Keystore там нет.
                log::write(&format!("{name}: не расшифровывается ({e}), файл удалён"));
                let _ = std::fs::remove_file(self.path(name));
                return None;
            }
            Err(e) => {
                // Временный сбой хранилища: файл не трогаем, при следующем запуске попробуем снова.
                log::write(&format!("{name}: не расшифровался сейчас ({e})"));
                return None;
            }
        };
        serde_json::from_slice(&plain).ok()
    }

    fn write_sealed<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
        let plain = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        let sealed = self.app.abs_vpn().seal(&plain).map_err(|e| e.to_string())?;
        crate::vpn::replace(&self.path(name), &sealed).map_err(|e| e.to_string())
    }

    /// Загружает сохранённые ключ и подписку. Первый вызов — с диска, остальные сразу возвращаются.
    /// Возвращает true, если загрузка произошла сейчас.
    pub fn ensure_loaded(&self) -> bool {
        let _guard = self
            .loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.state().loaded {
            return false;
        }
        let key_file: Option<KeyFile> = self.read_sealed("key.bin");
        let saved: Option<SubscriptionFile> = key_file
            .as_ref()
            .and_then(|_| self.read_sealed("subscription.bin"));
        let current = saved.and_then(|file| match parse_body(file.body.expose(), &self.config) {
            Ok(parsed) => Some(Current { file, parsed }),
            Err(e) => {
                log::write(&format!("сохранённая подписка не разобралась: {e}"));
                None
            }
        });
        let mut state = self.state();
        state.loaded = true;
        if let Some(file) = key_file {
            state.key = Some(file.key);
            state.hwid = key::is_valid_hwid(&file.hwid).then_some(file.hwid);
        }
        log::write(&format!(
            "запуск: ключ {}, серверов в сохранённой подписке {}",
            if state.key.is_some() {
                "есть"
            } else {
                "нет"
            },
            current.as_ref().map_or(0, |c| c.parsed.list.len())
        ));
        state.current = current;
        true
    }

    // ------------------------------------------------------------ снимок

    pub fn view(&self) -> View {
        let state = self.state();
        let now = now_ms();
        View {
            key: state.key.as_ref().map(|k| MaskedKey {
                masked: key::mask(k),
            }),
            subscription: state.current.as_ref().map(|c| SubscriptionView {
                expires_at: c.file.info.expires_at,
                updated_at: c.file.fetched_at,
                traffic_refill_at: c.file.info.refill_at,
                limit: c.file.info.limit(now).filter(|l| *l != Limit::Expired),
            }),
            list: ListView {
                status: if state.key.is_some() && state.current.is_none() && !state.failed {
                    "loading"
                } else {
                    "ready"
                },
                refreshing: state.refreshing,
                servers: state
                    .current
                    .as_ref()
                    .map(|c| c.parsed.list.clone())
                    .unwrap_or_default(),
            },
        }
    }

    /// Строка о подписке для отчёта в поддержку: без ключа.
    pub fn report(&self, now: u64) -> String {
        let state = self.state();
        if state.key.is_none() {
            return "ключа нет".into();
        }
        let Some(current) = state.current.as_ref() else {
            return "ключ есть, подписка не скачана".into();
        };
        let day = |ms: u64| {
            let text = abs_core::report::utc(ms / 1000);
            text.get(..10).unwrap_or(&text).to_string()
        };
        let info = &current.file.info;
        let until = info
            .expires_at
            .map_or_else(|| "без срока".into(), |ms| format!("до {}", day(ms)));
        let limit = info
            .limit(now)
            .map(|l| format!(", ограничение {l:?}"))
            .unwrap_or_default();
        format!(
            "{until}{limit}, обновлена {} мин назад",
            now.saturating_sub(current.file.fetched_at) / 60_000
        )
    }

    fn emit(&self) {
        let _ = self.app.emit(EVENT, self.view());
    }

    /// Скопировать ключ в буфер (настройки → «Скопировать ключ»).
    pub fn key(&self) -> Option<Key> {
        self.state().key.clone()
    }

    // ------------------------------------------------------------ серверы

    /// Конфиг сервера из подписки как есть: его готовит и проверяет тот, кто запускает ядро.
    pub fn server_config(&self, id: &str) -> Option<Secret<serde_json::Value>> {
        let state = self.state();
        let current = state.current.as_ref()?;
        let list = &current.parsed.list;
        let server = list
            .best
            .iter()
            .chain(list.servers())
            .find(|s| s.id == id)?;
        current
            .parsed
            .configs
            .expose()
            .get(server.config)
            .cloned()
            .map(Secret::new)
    }

    /// id всех строк списка по порядку, «Лучшая локация» — первая.
    pub fn server_ids(&self) -> Vec<String> {
        let state = self.state();
        state.current.as_ref().map_or_else(Vec::new, |current| {
            let list = &current.parsed.list;
            let rows = list.best.iter().chain(list.servers());
            rows.map(|s| s.id.clone()).collect()
        })
    }

    /// Есть ли конфиг для этого id: и у серверов, и у «Лучшей локации».
    pub fn has_config(&self, id: &str) -> bool {
        self.server_config(id).is_some()
    }

    /// Сервер с таким id есть в списке (не считая «Лучшей локации»).
    pub fn has_server(&self, id: &str) -> bool {
        self.server_name(id, Lang::Ru).is_some()
    }

    /// Название сервера для трея, уведомления и виджетов: то же, что в интерфейсе.
    pub fn server_name(&self, id: &str, lang: Lang) -> Option<String> {
        let state = self.state();
        let list = &state.current.as_ref()?.parsed.list;
        let server = list.servers().find(|s| s.id == id)?;
        Some(match lang {
            Lang::Ru => server.name.clone(),
            Lang::En => english_name(&server.name, server.country.as_deref()),
        })
    }

    // ------------------------------------------------------------ загрузка

    fn hwid(&self) -> String {
        if let Some(id) = self.state().hwid.clone() {
            return id;
        }
        let mut random = [0u8; 32];
        if getrandom::fill(&mut random).is_err() {
            // Без системного генератора — время и адрес в памяти: id всё равно случайный для панели.
            let seed = now_ms().to_le_bytes();
            for (i, b) in random.iter_mut().enumerate() {
                *b = seed[i % seed.len()]
                    .wrapping_add(u8::try_from(i).unwrap_or(0).wrapping_mul(37));
            }
        }
        let id = key::make_hwid(&random);
        self.state().hwid = Some(id.clone());
        id
    }

    fn download(&self, key: &Key, hwid: &str) -> Result<(SubscriptionFile, Parsed), KeyErrorCode> {
        let device = self.app.abs_vpn().device();
        let version = self.app.package_info().version.to_string();
        let headers = key::request_headers(&self.config, &version, hwid, &device);
        let response = http::get(key.expose(), &headers).map_err(|e| match e {
            FetchError::Offline(why) => {
                log::write(&format!("подписка не скачалась: {why}"));
                KeyErrorCode::Offline
            }
            FetchError::Failed(why) => {
                log::write(&format!("подписка не скачалась: {why}"));
                KeyErrorCode::Unavailable
            }
        })?;
        let headers = response
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()));
        let (info, parsed) = parse_response(response.status, headers, &response.body, &self.config)
            .map_err(|e| {
                log::write(&format!("подписка не принята: {e}"));
                match e {
                    ResponseError::NotFound(_) => KeyErrorCode::NotFound,
                    ResponseError::Status(_)
                    | ResponseError::HwidNotSupported
                    | ResponseError::Body(_) => KeyErrorCode::Unavailable,
                }
            })?;
        if !parsed.list.unknown_markers.is_empty() {
            log::write(&format!(
                "неизвестные метки: {}",
                parsed.list.unknown_markers.join(" ")
            ));
        }
        let file = SubscriptionFile {
            body: Secret::new(response.body),
            info,
            fetched_at: now_ms(),
        };
        Ok((file, parsed))
    }

    /// Скачивает подписку с первого домена, который ответит. Возвращает и ключ с этим доменом.
    /// Не ответил ни один — узнаёт, не сменил ли владелец домены, и пробует новые.
    fn download_any(
        &self,
        key: &Key,
        hwid: &str,
    ) -> Result<(Key, SubscriptionFile, Parsed), KeyErrorCode> {
        let mut tried: Vec<String> = Vec::new();
        let mut error = KeyErrorCode::Offline;
        for asked in [false, true] {
            if asked {
                self.notices.refresh(ASK_AGAIN);
            }
            for address in key::addresses(key, &self.notices.config()) {
                if tried.contains(address.expose()) {
                    continue;
                }
                match self.download(&address, hwid) {
                    Ok((file, parsed)) => return Ok((address, file, parsed)),
                    Err(e) if e.weight() >= error.weight() => error = e,
                    Err(_) => {}
                }
                tried.push(address.expose().clone());
            }
        }
        Err(error)
    }

    /// Проверяет, наш ли это ключ. Домен незнакомый — возможно, он новый: спрашиваем список.
    pub fn parse_key(&self, input: &str) -> Result<Key, KeyError> {
        let first = key::parse_key(input, &self.notices.config());
        if first.is_ok() || !key::looks_like_link(input) {
            return first;
        }
        self.notices.refresh(ASK_AGAIN);
        key::parse_key(input, &self.notices.config())
    }

    fn log_list(&self, what: &str, current: &Current) {
        let list = &current.parsed.list;
        let protocols: Vec<String> = list
            .best
            .iter()
            .chain(list.servers())
            .map(|s| format!("{}:{}", s.id, s.protocol.map_or("?", |p| p.label())))
            .collect();
        log::write(&format!(
            "{what}: секций {}, серверов {}, сообщений панели {}, ограничение {:?}; {}",
            list.sections.len(),
            list.len(),
            list.messages,
            current.file.info.limit(now_ms()),
            protocols.join(" ")
        ));
    }

    /// Проверить новый ключ и сохранить его. Старый ключ работает, пока новый не проверен.
    pub fn submit(&self, input: &str) -> Result<(), KeyErrorCode> {
        self.ensure_loaded();
        let key = self.parse_key(input).map_err(|KeyError::Invalid| {
            log::write("ключ не принят: не ссылка на подписку ABS VPN");
            KeyErrorCode::Invalid
        })?;
        let hwid = self.hwid();
        let (key, file, parsed) = self.download_any(&key, &hwid)?;
        if file.info.devices_limit {
            log::write("ключ не принят: лимит устройств");
            return Err(KeyErrorCode::Devices);
        }
        let _writing = self
            .writing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.write_sealed(
            "key.bin",
            &KeyFile {
                key: key.clone(),
                hwid,
            },
        )
        .map_err(|e| {
            log::write(&format!("ключ не сохранился: {e}"));
            KeyErrorCode::Unavailable
        })?;
        if let Err(e) = self.write_sealed("subscription.bin", &file) {
            log::write(&format!("подписка не сохранилась: {e}"));
        }
        let current = Current { file, parsed };
        self.log_list("ключ принят", &current);
        {
            let mut state = self.state();
            state.key = Some(key);
            state.current = Some(current);
            state.generation += 1;
            state.attempted_at = now_ms();
            state.failed = false;
        }
        drop(_writing);
        self.emit();
        Ok(())
    }

    /// Подписка сейчас скачивается: по окончании придёт ещё одно событие.
    pub fn refreshing(&self) -> bool {
        self.state().refreshing
    }

    /// Обновить подписку. Не скачалось — остаётся старая, список не пустеет.
    pub fn refresh(&self) {
        self.ensure_loaded();
        let (key, generation) = {
            let mut state = self.state();
            let Some(key) = state.key.clone() else { return };
            if state.refreshing {
                return;
            }
            state.refreshing = true;
            state.attempted_at = now_ms();
            (key, state.generation)
        };
        self.emit();
        let hwid = self.hwid();
        let result = self.download_any(&key, &hwid);
        {
            let _writing = self
                .writing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let same_key = self.state().generation == generation;
            let failed = result.is_err();
            if same_key && let Ok((address, file, parsed)) = result {
                if address.expose() != key.expose() {
                    // Ответил другой домен: дальше начинаем с него, и копируется ключ уже с ним.
                    log::write("домен подписки сменился, ключ тот же");
                    let file = KeyFile {
                        key: address.clone(),
                        hwid: hwid.clone(),
                    };
                    match self.write_sealed("key.bin", &file) {
                        Ok(()) => self.state().key = Some(address),
                        Err(e) => log::write(&format!("ключ не сохранился: {e}")),
                    }
                }
                if let Err(e) = self.write_sealed("subscription.bin", &file) {
                    log::write(&format!("подписка не сохранилась: {e}"));
                }
                let current = Current { file, parsed };
                self.log_list("подписка обновлена", &current);
                self.state().current = Some(current);
            }
            let mut state = self.state();
            state.refreshing = false;
            if same_key {
                state.failed = failed;
            }
        }
        self.emit();
    }

    /// Пора ли обновляться: интервал из панели после удачной загрузки, 15 минут после неудачной.
    fn due(&self, now: u64) -> bool {
        let state = self.state();
        if state.key.is_none() || state.refreshing {
            return false;
        }
        let since_attempt = now.saturating_sub(state.attempted_at);
        let Some(current) = &state.current else {
            return since_attempt >= u64::try_from(RETRY.as_millis()).unwrap_or(u64::MAX);
        };
        let every = u64::from(current.file.info.update_every_hours()) * 3_600_000;
        let since_success = now.saturating_sub(current.file.fetched_at);
        since_success >= every
            && since_attempt >= u64::try_from(RETRY.as_millis()).unwrap_or(u64::MAX)
    }

    /// Обновление при запуске и по расписанию. Проверяем раз в минуту, а не спим до срока:
    /// так после сна компьютера подписка обновится сразу.
    pub fn start(self: &Arc<Self>) {
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            if this.ensure_loaded() {
                this.emit();
            }
            this.refresh();
            loop {
                std::thread::sleep(Duration::from_secs(60));
                if this.due(now_ms()) {
                    this.refresh();
                }
            }
        });
    }
}
