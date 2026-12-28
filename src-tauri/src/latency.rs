//! Задержка серверов (`docs/core.md`, «Задержка и доступность»): что проверять, в каком порядке
//! и когда. Ядро для проверки запускает плагин (служба Windows или процесс `:probe`),
//! сам замер — `abs_probe`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use abs_core::AppConfig;
use abs_core::probe::{Item, plan};
use abs_core::subscription::Protocol;
use abs_probe::{Entry, Meter, Outcome};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_abs_vpn::{AbsVpnExt, ProbeError};

use crate::{Sub, log};

/// Событие для интерфейса: поменялась задержка.
pub const EVENT: &str = "abs://latency";
/// Без просьбы человека список перепроверяем не чаще.
const FRESH: Duration = Duration::from_secs(60);
/// Столько строк проверяет один запуск ядра. Между запусками вперёд выходят строки,
/// которые человек видит сейчас.
const CHUNK: usize = 15;

/// Строка списка: то же, что `Latency` в `src/vpn/types.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Latency {
    Checking,
    Ok {
        ms: u32,
        /// Протокол сервера, который ответил: у балансера он может отличаться от первого.
        protocol: Option<Protocol>,
    },
    Down,
}

impl From<Outcome> for Latency {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Alive { ms, protocol } => Self::Ok { ms, protocol },
            Outcome::Down => Self::Down,
        }
    }
}

pub type View = HashMap<String, Latency>;

#[derive(Default)]
struct State {
    rows: View,
    /// Строки на экране: проверяются первыми.
    visible: Vec<String>,
    running: bool,
    finished: Option<Instant>,
    /// Меняется при смене ключа: ответы прежних серверов к новому списку не относятся.
    generation: u64,
    /// Меняется, когда просят проверить: список строк мог стать другим.
    version: u64,
    /// Не ответили: в конце проверяем ещё раз. Один потерянный пакет — не поломка сервера.
    doubt: HashSet<String>,
    /// Перепроверяются или уже перепроверены: третьего раза не будет.
    second: HashSet<String>,
}

impl State {
    /// Отмечает строки, которые пора проверить. `ids` — весь список по порядку.
    /// `true` — нужно запустить проверку.
    fn request(&mut self, ids: &[String], visible: Vec<String>, force: bool, now: Instant) -> bool {
        self.visible = visible;
        self.version += 1;
        let known: HashSet<&String> = ids.iter().collect();
        self.rows.retain(|id, _| known.contains(id));
        // Просьба человека действует и во время проверки: готовые строки встают в очередь снова.
        let stale = force
            || (!self.running
                && self
                    .finished
                    .is_none_or(|at| now.saturating_duration_since(at) >= FRESH));
        let mut added = false;
        for id in ids {
            if stale || !self.rows.contains_key(id) {
                self.rows.insert(id.clone(), Latency::Checking);
                self.doubt.remove(id);
                self.second.remove(id);
                added = true;
            }
        }
        if !added || self.running {
            return false;
        }
        self.running = true;
        true
    }

    /// Следующие строки: сначала видимые, потом остальные сверху вниз, в конце — ещё раз те,
    /// что не ответили (на экране у них уже «Недоступен»). Пусто — всё проверено.
    /// `version` — какой она была, когда читали `ids`: если с тех пор попросили проверить ещё,
    /// список устарел и заканчивать рано.
    fn next(&mut self, ids: &[String], version: u64, now: Instant) -> Vec<String> {
        let waiting = |id: &&String| self.rows.get(*id) == Some(&Latency::Checking);
        let visible: HashSet<&String> = self.visible.iter().collect();
        let (mut first, rest): (Vec<&String>, Vec<&String>) = ids
            .iter()
            .filter(waiting)
            .partition(|id| visible.contains(*id));
        first.extend(rest);
        if first.is_empty() {
            first = ids.iter().filter(|id| self.doubt.contains(*id)).collect();
        }
        let chunk: Vec<String> = first.into_iter().take(CHUNK).cloned().collect();
        for id in &chunk {
            if self.doubt.remove(id) {
                self.second.insert(id.clone());
            }
        }
        if chunk.is_empty() && self.version == version {
            self.stop(Some(now));
        }
        chunk
    }

    /// Проверка закончилась или сорвалась: точек «идёт проверка» остаться не должно.
    fn stop(&mut self, finished: Option<Instant>) {
        self.rows.retain(|_, row| *row != Latency::Checking);
        if finished.is_none() {
            // Сеть могла пропасть посреди проверки: без второй попытки «Недоступен» не верим.
            let (doubt, second) = (&self.doubt, &self.second);
            self.rows.retain(|id, row| {
                *row != Latency::Down || !(doubt.contains(id) || second.contains(id))
            });
        }
        self.running = false;
        self.finished = finished;
        self.doubt.clear();
        self.second.clear();
    }

    fn apply(&mut self, generation: u64, id: &str, latency: Latency) -> bool {
        if self.generation != generation {
            return false;
        }
        match self.rows.get_mut(id) {
            Some(row) if *row == Latency::Checking => {
                *row = latency;
                true
            }
            // Перепроверка: сервер всё-таки ответил.
            Some(row) if self.second.contains(id) && matches!(latency, Latency::Ok { .. }) => {
                *row = latency;
                true
            }
            _ => false,
        }
    }
}

pub struct Prober {
    app: AppHandle,
    sub: Sub,
    meter: Option<Meter>,
    state: Mutex<State>,
    /// Проверка одна: новая ждёт, пока прежняя закроет за собой процесс `:probe`.
    turn: Mutex<()>,
    /// Снимок и его отправка — одно действие: иначе старый снимок обгонит новый.
    sending: Mutex<()>,
}

impl Prober {
    pub fn new(app: AppHandle, sub: Sub, config: &AppConfig) -> Arc<Self> {
        let meter = Meter::new(config)
            .map_err(|e| log::write(&format!("проверка серверов: {e}")))
            .ok();
        Arc::new(Self {
            app,
            sub,
            meter,
            state: Mutex::default(),
            turn: Mutex::default(),
            sending: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ядро для проверки одно на всех: пока значение живо, замер задержек ждёт.
    pub fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> View {
        self.state().rows.clone()
    }

    fn emit(&self) {
        let _sending = self.sending.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self.app.emit(EVENT, self.view());
    }

    /// Ключ сменился: прежние цифры ни о чём не говорят.
    pub fn reset(&self) {
        {
            let mut state = self.state();
            state.rows.clear();
            state.finished = None;
            state.generation += 1;
            state.doubt.clear();
            state.second.clear();
        }
        self.emit();
    }

    /// Проверить список. `force` — попросил человек; иначе не чаще раза в минуту,
    /// а новые строки — сразу.
    pub fn check(self: &Arc<Self>, visible: Vec<String>, force: bool) {
        self.sub.ensure_loaded();
        let ids = self.sub.server_ids();
        let start = self.state().request(&ids, visible, force, Instant::now());
        self.emit();
        if !start {
            return;
        }
        let this = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("latency".into())
            .spawn(move || this.work());
        if spawned.is_err() {
            self.state().stop(None);
            self.emit();
        }
    }

    fn work(&self) {
        let _turn = self.turn();
        let started = Instant::now();
        let (mut alive, mut down) = (0usize, 0usize);
        loop {
            let version = self.state().version;
            let ids = self.sub.server_ids();
            let (chunk, generation, running) = {
                let mut state = self.state();
                let chunk = state.next(&ids, version, Instant::now());
                (chunk, state.generation, state.running)
            };
            if chunk.is_empty() {
                if running {
                    continue;
                }
                break;
            }
            let mut items = Vec::with_capacity(chunk.len());
            for id in chunk {
                match self.sub.server_config(&id) {
                    Some(config) => items.push(Item { server: id, config }),
                    // Сервер только что пропал из подписки.
                    None => {
                        self.state().rows.remove(&id);
                    }
                }
            }
            if let Err(why) = self.probe(items, generation) {
                self.state().stop(None);
                log::write(&format!("проверка серверов не удалась: {why}"));
                break;
            }
        }
        self.app.abs_vpn().probe_end();
        for row in self.view().values() {
            match row {
                Latency::Ok { .. } => alive += 1,
                Latency::Down => down += 1,
                Latency::Checking => {}
            }
        }
        log::write(&format!(
            "проверка серверов: работают {alive}, недоступны {down}, {} мс",
            started.elapsed().as_millis()
        ));
        self.emit();
    }

    /// Ответ замера. Не ответил в первый раз — запоминаем, чтобы проверить ещё раз.
    fn measured(&self, generation: u64, id: &str, latency: Latency) {
        {
            let mut state = self.state();
            if latency == Latency::Down
                && state.generation == generation
                && !state.second.contains(id)
            {
                state.doubt.insert(id.to_string());
            }
        }
        self.set(generation, id, latency);
    }

    fn set(&self, generation: u64, id: &str, latency: Latency) {
        let changed = self.state().apply(generation, id, latency);
        if changed {
            self.emit();
        }
    }

    /// Проверяет строки одним запуском ядра. Ядро не приняло какой-то из серверов — делим
    /// список пополам, пока не найдём его: остальные строки от него не страдают.
    fn probe(&self, items: Vec<Item>, generation: u64) -> Result<(), String> {
        let Some(meter) = &self.meter else {
            return Err("адрес проверки не задан".into());
        };
        let mut left = vec![items];
        while let Some(items) = left.pop() {
            // Ключ сменили: эти серверы больше не нужны.
            if self.state().generation != generation {
                return Ok(());
            }
            // Конфиг, который не запустится совсем, ядру не отдаём.
            let (rows, items): (Vec<_>, Vec<_>) = plan(&items)
                .into_iter()
                .zip(items)
                .filter(|(row, _)| {
                    if row.groups.is_empty() {
                        self.set(generation, &row.server, Latency::Down);
                    }
                    !row.groups.is_empty()
                })
                .unzip();
            if items.is_empty() {
                continue;
            }
            // Имена серверов на входе ядра зависят от номера строки: без выброшенных строк
            // номера другие.
            let rows = if rows.len() == items.len() {
                plan(&items)
            } else {
                rows
            };
            match self.app.abs_vpn().probe_start(&items) {
                Ok(core) => {
                    let entry = Entry {
                        port: core.port,
                        password: core.password.clone(),
                    };
                    let done = Mutex::new(HashSet::new());
                    let whole = meter.run(
                        &entry,
                        &rows,
                        &|| self.state().generation == generation,
                        &|id, outcome| {
                            done.lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .insert(id.to_string());
                            self.measured(generation, id, outcome.into());
                        },
                    );
                    self.app.abs_vpn().probe_stop(core);
                    if whole {
                        continue;
                    }
                    // Ядро пропало посреди проверки: оставшиеся строки — ещё раз. Не продвинулись —
                    // делим, чтобы сервер, от которого падает ядро, не мешал остальным.
                    let done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
                    let alone = items.len() == 1;
                    let mut rest: Vec<Item> = items
                        .into_iter()
                        .filter(|item| !done.contains(&item.server))
                        .collect();
                    if alone {
                        for item in rest {
                            self.measured(generation, &item.server, Latency::Down);
                        }
                    } else if done.is_empty() {
                        let tail = rest.split_off(rest.len() / 2);
                        left.push(tail);
                        left.push(rest);
                    } else {
                        left.push(rest);
                    }
                }
                Err(ProbeError::Rejected) if items.len() == 1 => {
                    self.set(generation, &items[0].server, Latency::Down);
                }
                Err(ProbeError::Rejected) => {
                    let mut items = items;
                    let tail = items.split_off(items.len() / 2);
                    left.push(tail);
                    left.push(items);
                }
                Err(ProbeError::Offline) => return Err("нет сети".into()),
                Err(ProbeError::Unavailable(why)) => return Err(why),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("s{i}")).collect()
    }

    const OK: Latency = Latency::Ok {
        ms: 5,
        protocol: None,
    };

    #[test]
    fn visible_rows_go_first() {
        let (ids, now) = (ids(40), Instant::now());
        let mut state = State::default();
        assert!(state.request(&ids, vec!["s30".into(), "s31".into()], false, now));
        let chunk = state.next(&ids, state.version, now);
        assert_eq!(chunk.len(), CHUNK);
        assert_eq!(&chunk[..3], ["s30", "s31", "s0"]);
        for id in &chunk {
            assert!(state.apply(0, id, OK));
        }
        // Кнопка обновления во время проверки: проверенные строки — снова в очередь.
        assert!(!state.request(&ids, vec!["s30".into()], true, now));
        assert_eq!(state.rows["s30"], Latency::Checking);
        for id in &chunk {
            assert!(state.apply(0, id, OK));
        }
        // Человек прокрутил список: дальше — то, что он видит теперь. Второй проверки нет.
        assert!(!state.request(&ids, vec!["s39".into()], false, now));
        assert_eq!(state.next(&ids, state.version, now)[0], "s39");
    }

    #[test]
    fn not_more_often_than_once_a_minute() {
        let (ids, now) = (ids(2), Instant::now());
        let mut state = State::default();
        assert!(state.request(&ids, vec![], false, now));
        for id in state.next(&ids, state.version, now) {
            state.apply(0, &id, OK);
        }
        assert!(state.next(&ids, state.version, now).is_empty() && !state.running);
        // Список открыли снова: цифры свежие.
        assert!(!state.request(&ids, vec![], false, now + FRESH / 2));
        assert_eq!(state.rows["s0"], OK);
        // Появился новый сервер: проверяем только его.
        let more = super::tests::ids(3);
        assert!(state.request(&more, vec![], false, now + FRESH / 2));
        assert_eq!(state.next(&more, state.version, now + FRESH / 2), ["s2"]);
        state.apply(0, "s2", Latency::Down);
        assert!(state.next(&more, state.version, now + FRESH / 2).is_empty());
        // По кнопке — всё и сразу; через минуту — само.
        assert!(state.request(&more, vec![], true, now + FRESH / 2));
        state.stop(Some(now));
        assert!(state.request(&more, vec![], false, now + FRESH));
    }

    #[test]
    fn request_during_the_last_step_is_not_lost() {
        let (few, more, now) = (ids(1), ids(2), Instant::now());
        let mut state = State::default();
        state.request(&few, vec![], false, now);
        let old = state.version;
        state.next(&few, old, now);
        state.apply(0, "s0", OK);
        // Список прочитан до того, как в нём появился новый сервер.
        assert!(!state.request(&more, vec![], false, now));
        assert!(state.next(&few, old, now).is_empty() && state.running);
        assert_eq!(state.next(&more, state.version, now), ["s1"]);
    }

    #[test]
    fn silent_servers_are_checked_twice() {
        let (ids, now) = (ids(3), Instant::now());
        let mut state = State::default();
        state.request(&ids, vec![], false, now);
        assert_eq!(state.next(&ids, state.version, now).len(), 3);
        state.apply(0, "s0", OK);
        for id in ["s1", "s2"] {
            state.apply(0, id, Latency::Down);
            state.doubt.insert(id.into());
        }
        // Второй раз — только они; на экране пока «Недоступен», а не точка.
        assert_eq!(state.next(&ids, state.version, now), ["s1", "s2"]);
        assert_eq!(state.rows["s1"], Latency::Down);
        assert!(state.apply(0, "s1", OK));
        assert!(!state.apply(0, "s2", Latency::Down));
        assert!(state.next(&ids, state.version, now).is_empty() && !state.running);
        assert_eq!((state.rows["s1"], state.rows["s2"]), (OK, Latency::Down));
    }

    #[test]
    fn failed_check_leaves_no_dots() {
        let (ids, now) = (ids(2), Instant::now());
        let mut state = State::default();
        state.request(&ids, vec![], false, now);
        state.apply(0, "s0", OK);
        state.stop(None);
        assert_eq!(state.rows.len(), 1);
        // Сеть пропала посреди проверки: неподтверждённый «Недоступен» тоже исчезает.
        state.request(&ids, vec![], false, now);
        state.apply(0, "s1", Latency::Down);
        state.doubt.insert("s1".into());
        state.stop(None);
        assert!(!state.rows.contains_key("s1"));
        // Проверка сорвалась: при следующем открытии списка пробуем снова.
        assert!(state.request(&ids, vec![], false, now));
        // Ответ для прежнего ключа не принимается.
        state.generation += 1;
        assert!(!state.apply(0, "s0", OK));
        // Сервер исчез из подписки — исчезла и его цифра.
        state.request(&ids[..1], vec![], false, now);
        assert_eq!(state.rows.len(), 1);
    }

    #[test]
    fn view_matches_the_interface() {
        let text = |l| serde_json::to_string(&l).unwrap_or_default();
        assert_eq!(text(Latency::Checking), r#"{"state":"checking"}"#);
        assert_eq!(text(Latency::Down), r#"{"state":"down"}"#);
        assert_eq!(
            text(Latency::Ok {
                ms: 31,
                protocol: Some(Protocol::Hysteria2)
            }),
            r#"{"state":"ok","ms":31,"protocol":"hysteria2"}"#
        );
    }
}
