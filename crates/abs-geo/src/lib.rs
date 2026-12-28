//! Обновление геобаз (`docs/core.md`, «Геобазы»).
//!
//! Базы, вшитые в приложение, лежат отдельно и не меняются: они всегда в запасе. Скачанные
//! живут в своей папке, каждая пара файлов — в подпапке с именем по содержимому, а `state.json`
//! говорит, какой парой пользоваться. Новая пара проходит проверки по порядку:
//!
//! 1. контрольная сумма совпала с опубликованной;
//! 2. файл читается целиком, до последнего байта, и в нём есть категории;
//! 3. база не «похудела» на пятую часть и не потеряла категории — иначе ждём три дня:
//!    ошибку в базе за это время исправят, а настоящее изменение останется;
//! 4. ядро читает все категории и принимает конфиг, с которым работает VPN. Это делает тот,
//!    кто вызывает: ядро запускается на Windows и Android по-разному.
//!
//! До четвёртой проверки `state.json` не меняется, поэтому сбой на любом шаге ничего не портит.
#![forbid(unsafe_code)]

pub mod http;

use std::path::{Path, PathBuf};

use abs_core::geo::{GeoBases, inspect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const GEOIP: &str = "geoip.dat";
pub const GEOSITE: &str = "geosite.dat";
const STATE: &str = "state.json";

const HOUR_MS: u64 = 60 * 60 * 1000;
/// Как часто спрашиваем, не вышла ли новая база.
const PERIOD_MS: u64 = 24 * HOUR_MS;
/// Не получилось — пробуем снова через столько.
const RETRY_MS: u64 = HOUR_MS;
/// Столько подозрительная база ждёт исправления.
const DOUBT_MS: u64 = 3 * 24 * HOUR_MS;
/// Больше не качаем: сейчас база — сотни килобайт.
const MAX_BASE: u64 = 64 * 1024 * 1024;
const MAX_SUM: u64 = 1024;

/// Откуда качать: `core/versions.json`, те же адреса, что у `scripts/fetch.mjs`.
fn links() -> Option<[(String, String); 2]> {
    let versions: serde_json::Value =
        serde_json::from_str(include_str!("../../../core/versions.json")).ok()?;
    let link = |name: &str| {
        let base = &versions["geo"][name];
        Some((
            base["url"].as_str()?.to_string(),
            base["sha256url"].as_str()?.to_string(),
        ))
    };
    Some([link(GEOIP)?, link(GEOSITE)?])
}

/// Загрузка одного файла. Ответ длиннее `limit` — ошибка.
pub trait Fetch {
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, String>;
}

pub fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Пара файлов: папка и контрольные суммы.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bases {
    pub dir: PathBuf,
    pub geoip: String,
    pub geosite: String,
}

impl Bases {
    /// Файлы в папке как есть.
    pub fn read(dir: &Path) -> std::io::Result<Self> {
        Ok(Self {
            geoip: sha256(&std::fs::read(dir.join(GEOIP))?),
            geosite: sha256(&std::fs::read(dir.join(GEOSITE))?),
            dir: dir.to_path_buf(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Current {
    /// Имя подпапки.
    dir: String,
    geoip: String,
    geosite: String,
    /// Сборка приложения, при которой скачаны. В новой сборке свои базы свежее, а ядро другое:
    /// прежние больше не нужны.
    origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// Раньше этого времени не проверяем (мс с 1970 года). Поле читает и `Geo.kt`.
    next_at: u64,
    /// С какого времени базы на сервере выглядят подозрительно.
    doubt_since: Option<u64>,
    current: Option<Current>,
}

/// Новая пара, которая ждёт проверки ядром.
#[derive(Debug)]
pub struct Candidate {
    pub bases: Bases,
    /// Конфиг, в котором названы все категории новых баз (`GeoBases::everything`).
    pub everything: String,
}

#[derive(Debug)]
pub enum Step {
    /// Проверяли недавно.
    NotDue,
    /// Нового нет.
    Same,
    /// Новая база выглядит подозрительно: ждём. Внутри — чем.
    Doubt(String),
    /// Проверить ядром и вызвать `accept` или `refuse`.
    Ready(Candidate),
    /// Не скачалось или не прошло проверку.
    Failed(String),
}

/// Папка скачанных баз.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    origin: String,
}

struct Read {
    bases: GeoBases,
    sizes: [usize; 2],
}

fn read(geoip: &[u8], geosite: &[u8]) -> Result<Read, String> {
    for (name, data) in [(GEOIP, geoip), (GEOSITE, geosite)] {
        inspect(data).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(Read {
        bases: GeoBases::parse(geoip, geosite).map_err(|e| e.to_string())?,
        sizes: [geoip.len(), geosite.len()],
    })
}

/// Чем новая пара хуже нынешней.
fn doubt(old: &Read, new: &Read) -> Option<String> {
    let lost = old.bases.lost(&new.bases);
    if !lost.is_empty() {
        return Some(format!("пропали категории: {}", lost.join(", ")));
    }
    for ((name, old), new) in [GEOIP, GEOSITE].iter().zip(old.sizes).zip(new.sizes) {
        // Меньше на 20% и больше.
        if new.saturating_mul(5) <= old.saturating_mul(4) {
            return Some(format!("{name}: было {old} байт, стало {new}"));
        }
    }
    None
}

impl Store {
    /// `origin` — отметка сборки приложения: сменилась — скачанные базы больше не действуют.
    pub fn new(root: PathBuf, origin: String) -> Self {
        Self { root, origin }
    }

    fn state(&self) -> State {
        std::fs::read(self.root.join(STATE))
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, state: &State) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("{STATE} не записан ({})", e.kind());
        let text = serde_json::to_vec(state).map_err(|e| e.to_string())?;
        let new = self.root.join("state.new");
        std::fs::create_dir_all(&self.root).map_err(fail)?;
        std::fs::write(&new, text).map_err(fail)?;
        std::fs::rename(&new, self.root.join(STATE)).map_err(fail)
    }

    fn current_of(&self, state: &State) -> Option<Bases> {
        let current = state.current.as_ref()?;
        let plain = !current.dir.is_empty() && current.dir.bytes().all(|b| b.is_ascii_hexdigit());
        if current.origin != self.origin || !plain {
            return None;
        }
        let bases = Bases::read(&self.root.join(&current.dir)).ok()?;
        (bases.geoip == current.geoip && bases.geosite == current.geosite).then_some(bases)
    }

    /// Скачанные базы, если они есть и целы. `None` — пользуемся вшитыми.
    pub fn current(&self) -> Option<Bases> {
        self.current_of(&self.state())
    }

    /// Пора ли проверять. Часы перевели назад — тоже пора: иначе ждали бы годами.
    pub fn due(&self, now_ms: u64) -> bool {
        let next = self.state().next_at;
        now_ms >= next || next - now_ms > PERIOD_MS
    }

    /// Спрашивает сервер и, если есть что-то новое, качает и проверяет. `bundled` — папка
    /// вшитых баз.
    pub fn check(&self, bundled: &Path, fetch: &dyn Fetch, now_ms: u64) -> Step {
        if !self.due(now_ms) {
            return Step::NotDue;
        }
        let mut state = self.state();
        // Записываем сразу: оборвётся на полпути — не начнём снова тут же.
        state.next_at = now_ms + RETRY_MS;
        if let Err(why) = self.save(&state) {
            return Step::Failed(why);
        }
        let step = self.look(&mut state, bundled, fetch, now_ms);
        let known = matches!(step, Ok(Step::Same | Step::Doubt(_)));
        if known {
            state.next_at = now_ms + PERIOD_MS;
        }
        if let Err(why) = self.save(&state) {
            return Step::Failed(why);
        }
        step.unwrap_or_else(Step::Failed)
    }

    fn look(
        &self,
        state: &mut State,
        bundled: &Path,
        fetch: &dyn Fetch,
        now_ms: u64,
    ) -> Result<Step, String> {
        let unreadable = |e: std::io::Error| format!("свои базы не читаются ({})", e.kind());
        let current = match self.current_of(state) {
            Some(bases) => bases,
            None => Bases::read(bundled).map_err(unreadable)?,
        };
        let links = links().ok_or("нет адресов загрузки")?;
        let mut files: Vec<Vec<u8>> = Vec::new();
        let mut sums: Vec<String> = Vec::new();
        for ((name, (url, sum_url)), own) in [GEOIP, GEOSITE]
            .iter()
            .zip(&links)
            .zip([&current.geoip, &current.geosite])
        {
            let sum = fetch
                .get(sum_url, MAX_SUM)
                .map_err(|e| format!("{name}.sha256: {e}"))?;
            let sum = String::from_utf8_lossy(&sum)
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_lowercase();
            if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("{name}.sha256: это не контрольная сумма"));
            }
            if sum == *own {
                files.push(std::fs::read(current.dir.join(name)).map_err(unreadable)?);
            } else {
                let data = fetch
                    .get(url, MAX_BASE)
                    .map_err(|e| format!("{name}: {e}"))?;
                if sha256(&data) != sum {
                    return Err(format!("{name}: контрольная сумма не сошлась"));
                }
                files.push(data);
            }
            sums.push(sum);
        }
        let ([geoip, geosite], [geoip_sum, geosite_sum]) = (&files[..], &sums[..]) else {
            return Err("файлов не два".into());
        };
        if *geoip_sum == current.geoip && *geosite_sum == current.geosite {
            state.doubt_since = None;
            return Ok(Step::Same);
        }
        let new = read(geoip, geosite)?;
        let old = read(
            &std::fs::read(current.dir.join(GEOIP)).map_err(unreadable)?,
            &std::fs::read(current.dir.join(GEOSITE)).map_err(unreadable)?,
        )?;
        if let Some(why) = doubt(&old, &new) {
            // Часы перевели назад — считаем с начала, а не ждём, пока они догонят.
            let since = state.doubt_since.map_or(now_ms, |since| since.min(now_ms));
            state.doubt_since = Some(since);
            if now_ms.saturating_sub(since) < DOUBT_MS {
                return Ok(Step::Doubt(why));
            }
        } else {
            state.doubt_since = None;
        }
        let name = &sha256(format!("{geoip_sum}{geosite_sum}").as_bytes())[..16];
        let dir = self.root.join(name);
        let fail = |e: std::io::Error| format!("база не записалась ({})", e.kind());
        std::fs::create_dir_all(&dir).map_err(fail)?;
        std::fs::write(dir.join(GEOIP), geoip).map_err(fail)?;
        std::fs::write(dir.join(GEOSITE), geosite).map_err(fail)?;
        Ok(Step::Ready(Candidate {
            everything: new.bases.everything().to_string(),
            bases: Bases {
                dir,
                geoip: geoip_sum.clone(),
                geosite: geosite_sum.clone(),
            },
        }))
    }

    /// Ядро приняло новую пару: дальше пользуемся ей.
    pub fn accept(&self, bases: &Bases, now_ms: u64) -> Result<(), String> {
        let dir = bases
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let state = State {
            next_at: now_ms + PERIOD_MS,
            doubt_since: None,
            current: Some(Current {
                dir,
                geoip: bases.geoip.clone(),
                geosite: bases.geosite.clone(),
                origin: self.origin.clone(),
            }),
        };
        // Файлы на диске те, что проверяли.
        if self.current_of(&state).as_ref() != Some(bases) {
            return Err("новая база на диске повреждена".into());
        }
        self.save(&state)
    }

    /// Ядро не приняло новую пару: прежняя остаётся, завтра спросим снова. Папки убирает `clean`:
    /// только вызывающий знает, с какой ещё работает ядро.
    pub fn refuse(&self, now_ms: u64) {
        let mut state = self.state();
        state.next_at = now_ms + PERIOD_MS;
        let _ = self.save(&state);
    }

    /// Удаляет папки, которые больше не нужны. `keep` — с какими ещё работает ядро.
    pub fn clean(&self, keep: &[&Path]) {
        let current = self.state().current.map(|c| self.root.join(c.dir));
        for entry in std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            // `file_type` не идёт по ссылкам: чужую папку по ссылке не удалим.
            let folder = entry.file_type().is_ok_and(|t| t.is_dir());
            if folder && Some(&path) != current.as_ref() && !keep.contains(&path.as_path()) {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}
