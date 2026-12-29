//! Подключение, слежение за ядром и сетью, переподключение и Kill Switch. Здесь нет вызовов ОС:
//! всё, что зависит от Windows, спрятано за `Platform`, поэтому логика проверяется тестами
//! без сети и прав.
//!
//! На каждое «Подключить» — свой поток-сессия. Новая команда меняет номер поколения:
//! прежняя сессия замечает это, гасит своё ядро и выходит.
//!
//! Kill Switch: `hold` — интернет мимо VPN должен быть закрыт. Он включается с первым удачным
//! подключением и держится, пока человек не нажмёт «Отключить». Правила Windows к этому желанию
//! приводит одна функция, `settle`: кто бы ни менял `hold`, последним сработает последнее.
//!
//! «Приложения» (`split`): программы без VPN выходят в сеть через то же ядро. Поэтому, если пропал
//! сервер, ядро с выбором программ не останавливаем: без связи остаются только программы,
//! которые идут через VPN. Адреса сайтов на это время даёт запасной DNS (`spare`).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use abs_core::apps::{Choice, Mode as Choosing, Split};
use abs_core::diagnosis::{Findings, MARK, Outcome};
use abs_core::geo::GeoBases;
use abs_core::ipc::{Request, RequestError, Response, valid_server_id};
use abs_core::prepare::{self, prepare};
use abs_core::routing;
use abs_core::split::{self, Here, Package, Spare};
use abs_core::state::{Event, Machine, Status, TunnelError, TunnelState};
use abs_core::{AppConfig, Secret};
use serde_json::Value;

/// Есть ли сеть, в которую можно выйти.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uplink {
    Ok,
    Offline,
    /// Трафик уже забирает чужой туннель.
    OtherVpn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// Запрос через туннель прошёл.
    Ok,
    /// Адаптера ещё нет или запрос не прошёл: пробуем ещё.
    NotYet,
}

/// Что отвечает настоящая сеть, если спросить её мимо туннеля.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Пускает в интернет.
    Open,
    /// Вместо ответа показывает страницу входа (Wi-Fi в кафе, гостинице).
    Portal,
    /// Не отвечает.
    Closed,
}

/// Запущенное ядро.
pub trait Core: Send {
    /// Процесс уже завершился.
    fn exited(&mut self) -> bool;
    /// Завершить процесс и дождаться этого.
    fn kill(&mut self);
    /// Последние строки вывода без адресов и ключей: для журнала.
    fn output(&self) -> Vec<String>;
}

/// Всё, что зависит от ОС.
pub trait Platform: Send + Sync + 'static {
    type Core: Core;
    fn uplink(&self) -> Uplink;
    /// Под туннелем есть настоящая сеть.
    fn online(&self) -> bool;
    /// Счётчик: растёт, когда система сообщает о смене сети.
    fn changes(&self) -> u64;
    /// То же, что `changes`, но без мелочей о нашем собственном адаптере.
    fn others(&self) -> u64;
    /// Отпечаток настоящей сети под туннелем: другой — сеть и правда сменилась.
    fn place(&self) -> u64;
    /// Запрос мимо туннеля: не просит ли сеть войти.
    fn gate(&self) -> Gate;
    /// Ядро и выбранные геобазы на месте, контрольные суммы сходятся.
    fn verify(&self) -> Result<(), String>;
    /// Выбирает геобазы для нового подключения: самые новые из проверенных. До следующего
    /// выбора ядро работает с ними, даже если за это время вышли новые.
    fn geo(&self) -> Result<GeoBases, String>;
    /// Со скачанными базами ядро не приняло конфиг: выбирает вшитые. `None` — они и были.
    fn spare_geo(&self) -> Option<GeoBases> {
        None
    }
    /// `xray run -test`.
    fn test(&self, config: &Secret<String>) -> Result<(), String>;
    fn spawn(&self, config: &Secret<String>) -> Result<Self::Core, String>;
    /// Настоящий запрос через туннель.
    fn probe(&self) -> Probe;
    /// Как шли запросы через туннель с запуска ядра: для журнала, без адресов. Пусто или начинается
    /// с «; ».
    fn probes(&self) -> String {
        String::new()
    }
    /// Что проходит через туннель, а что нет: для отчёта в поддержку. `None` — адаптера нет.
    fn examine(&self) -> Option<Findings>;
    /// Получает ли Windows адреса сайтов, если спрашивает не той дорогой, которую проверяет
    /// `probe`. `None` — дорога та же.
    fn windows_dns(&self) -> Option<Outcome>;
    /// Закрыть интернет мимо VPN или обновить правила для нынешнего адаптера. Не вышло —
    /// прежние правила остаются как были.
    fn block(&self) -> Result<(), String>;
    /// Снять блокировку.
    fn unblock(&self) -> Result<(), String>;
    /// Блокировка уже стоит: осталась от прежнего запуска службы.
    fn blocked(&self) -> bool;
    /// После остановки ядра: сбросить то, что оно не успело убрать само.
    fn cleanup(&self);
    /// Наш адаптер уже есть.
    fn adapter(&self) -> bool;
    /// Папка самого приложения.
    fn home(&self) -> String;
    /// Папки программ из Microsoft Store.
    fn packages(&self) -> Vec<Package>;
    /// Запасной DNS для программ без VPN.
    fn spare(&self) -> Option<Spare>;
    /// Отвечает ли запасной DNS: только пока VPN не работает.
    fn open_spare(&self, open: bool);
    /// Windows спрашивала запасной DNS, пока он молчал: основной, через VPN, не ответил.
    fn spare_asked(&self) -> bool;
    fn now_ms(&self) -> u64;
    fn log(&self, message: &str);
}

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Сколько ждём первого удачного запроса через туннель.
    pub ready: Duration,
    /// Как часто проверяем ядро и повторяем запрос.
    pub poll: Duration,
    /// То же, пока подключаемся: каждая лишняя доля секунды здесь видна человеку.
    pub quick: Duration,
    /// Запрос через туннель молчит столько — отправляем ещё один, не дожидаясь прежнего.
    pub again: Duration,
    /// Пауза перед переподключением; растёт вдвое с каждой неудачей.
    pub backoff: Duration,
    /// Дольше этого паузы не растут.
    pub backoff_max: Duration,
    /// Сколько раз подряд пробуем поднять упавшее ядро без Kill Switch. С ним попытки не кончаются:
    /// интернет закрыт, и сдаться — значит оставить человека без него навсегда.
    pub restarts: u32,
    /// Столько проработали без сбоев — счётчик неудач обнуляется.
    pub stable: Duration,
    /// Сеть сменилась: столько ждём, пока изменения закончатся.
    pub settle: Duration,
    /// После стольких неудачных секунд говорим человеку, что интернет закрыт, и проверяем,
    /// не просит ли сеть войти.
    pub notice: Duration,
    /// Туннель не ожил после смены сети за это время — перезапускаем ядро.
    pub recheck: Duration,
    /// То же, если Windows сообщила о смене, а сеть прежняя: перезапуск, скорее всего, не поможет,
    /// зато прервёт связь программам без VPN.
    pub noise: Duration,
    /// Как часто проверяем, вошёл ли человек в сеть.
    pub gate: Duration,
    /// Дольше этого ради входа в сеть интернет открытым не держим: пробуем включить VPN.
    pub signing: Duration,
    /// Как часто смотрим, не появилась ли сеть, если Windows о ней не сообщила.
    pub offline: Duration,
    /// Не чаще этого проверяем туннель, когда DNS через него медлит.
    pub suspect: Duration,
    /// Как часто смотрим, не обновились ли выбранные программы из Microsoft Store.
    pub packages: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ready: Duration::from_secs(20),
            poll: Duration::from_millis(250),
            quick: Duration::from_millis(40),
            again: Duration::from_millis(500),
            backoff: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
            restarts: 3,
            stable: Duration::from_secs(60),
            settle: Duration::from_millis(700),
            notice: Duration::from_secs(4),
            recheck: Duration::from_secs(8),
            noise: Duration::from_secs(30),
            gate: Duration::from_secs(2),
            signing: Duration::from_secs(5 * 60),
            offline: Duration::from_secs(3),
            suspect: Duration::from_secs(10),
            packages: Duration::from_secs(60),
        }
    }
}

/// Ответ, который придёт из соседнего потока.
struct Answer<T>(Arc<Mutex<Option<T>>>);

impl<T> Clone for Answer<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Answer<T> {
    fn empty() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }

    fn known(answer: T) -> Self {
        Self(Arc::new(Mutex::new(Some(answer))))
    }

    fn slot(&self) -> MutexGuard<'_, Option<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn give(&self, answer: T) {
        *self.slot() = Some(answer);
    }

    fn ready(&self) -> bool {
        self.slot().is_some()
    }

    fn take(&self) -> Option<T> {
        self.slot().take()
    }
}

/// Больше стольких запросов через туннель одновременно не отправляем.
const RACERS: usize = 4;
/// Сколько ждём, пока сессия приостановит VPN ради страницы входа.
const SIGN_IN_TIME: Duration = Duration::from_secs(15);
/// Столько раз подряд сеть не ответила — это уже не страница входа, а просто нет связи.
const GATE_CLOSED: u32 = 5;
/// То же, пока человек входит в сеть: она может подолгу не отвечать.
const SIGNING_CLOSED: u32 = 15;

/// Вход в сеть на её странице.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignIn {
    No,
    /// Человек нажал «Войти в сеть».
    Asked,
    /// VPN приостановлен, блокировка снята: страницу можно открывать.
    Open,
}

struct Inner {
    machine: Machine,
    /// Меняется с каждой командой «Подключить» и «Отключить».
    generation: u64,
    /// Настройка Kill Switch.
    kill_switch: bool,
    /// Интернет мимо VPN должен быть закрыт.
    hold: bool,
    /// Правила Windows сейчас стоят.
    armed: bool,
    sign_in: SignIn,
    /// Блокировка снята только на время входа в сеть: чем бы он ни кончился, кроме отключения,
    /// её надо вернуть.
    paused: bool,
    /// Сколько раз компьютер проснулся.
    wakes: u64,
    /// Какие программы идут через VPN: выбор человека.
    apps: Choice,
    /// Сколько раз приложение присылало выбор.
    choices: u64,
}

struct Shared<P: Platform> {
    platform: P,
    app: AppConfig,
    timing: Timing,
    inner: Mutex<Inner>,
    changed: Condvar,
    /// Держит сессия, у которой запущено ядро: два ядра одновременно не работают.
    core: Mutex<()>,
    /// Проверка конфига идёт по одной: поток команд `connect` не плодит процессы ядра.
    checking: Mutex<()>,
    /// Правила Windows меняются по одному.
    filters: Mutex<()>,
    /// VPN перестал отвечать и с тех пор не работал, сколько бы раз ни запускали ядро.
    limp: AtomicBool,
    /// Через службу Windows адресов сайтов не получает: DNS идёт прямо через VPN. Цена — при обрыве
    /// VPN новые сайты не откроются и у программ без VPN.
    straight: AtomicBool,
    /// За это время ядро уже перезапускали в прежней сети: второй раз не поможет.
    retried: AtomicBool,
}

pub struct Engine<P: Platform> {
    shared: Arc<Shared<P>>,
}

impl<P: Platform> Clone for Engine<P> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

enum Start<C> {
    /// Туннель работает. Вместе с ядром — состояние сети перед удачной проверкой.
    Ready(C, Ground),
    Cancelled,
    /// Сеть просит войти: ядро остановлено.
    Portal,
    /// Ядро остановлено и нужно новое: поменяли выбор программ или сменилась сеть.
    Again,
    /// VPN отвечает, а Windows через службу адресов сайтов не получает. Ядро ещё работает: пока оно
    /// есть, собираем конфиг с прямой дорогой.
    Deaf(C),
    Failed(TunnelError),
}

/// Почему закончилась работа включённого VPN.
enum End {
    Cancelled,
    /// Ядро завершилось само.
    Crashed,
    /// Туннель не ожил после смены сети или сна: ядро нужно перезапустить.
    Stale,
    /// Человек поменял выбор программ, или выбранная программа обновилась и лежит в новой папке.
    Moved,
}

/// С чем запускаем ядро.
struct Plan {
    config: Secret<String>,
    /// Выбор программ, под который собран конфиг.
    choice: Choice,
    /// Что из него действует. `None` — через VPN идут все.
    split: Option<Split>,
    /// Условия, по которым ядро узнаёт выбранные программы.
    programs: Vec<String>,
    /// Адреса сайтов Windows спрашивает через службу (`spare`), а не прямо у раздела `dns`.
    detour: bool,
}

/// Состояние сети: `moment` меняется с каждым сообщением Windows, `others` — если оно не о нашем
/// адаптере, `place` — вместе с самой сетью.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Ground {
    moment: (u64, u64),
    others: u64,
    place: u64,
}

impl Ground {
    /// Сеть другая, или компьютер спал. Иначе Windows сообщила о мелочи.
    fn differs(self, old: Self) -> bool {
        self.place != old.place || self.moment.1 != old.moment.1
    }
}

/// Почему решили проверить туннель.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Doubt {
    /// Сменилась сеть, или компьютер проснулся.
    Network,
    /// Windows сообщила о смене, но сеть прежняя.
    Noise,
    /// Windows сообщила о нашем же адаптере: его только что создали.
    Echo,
    /// DNS через туннель не отвечает.
    Server,
}

/// Ответ сети, спрошенный заранее, в соседнем потоке.
type Early = Arc<Mutex<Option<Gate>>>;

/// Запросы через только что поднятый туннель идут внахлёст. Первый часто теряется, и ждать, пока он
/// отчается, — это лишние три секунды; следующий за это время уже проходит.
#[derive(Default)]
struct Race {
    /// Состояние сети перед запросом, который прошёл первым.
    won: Mutex<Option<Ground>>,
    /// Сколько запросов ещё ждут ответа.
    running: AtomicUsize,
}

impl Race {
    fn won(&self) -> Option<Ground> {
        *self.won.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Сколько занял каждый шаг подключения: для журнала.
struct Clock {
    /// Проверки и сборка конфига.
    ready: Duration,
    /// Ожидание, пока остановится прежнее ядро.
    turn: Duration,
}

/// Как подключаемся.
#[derive(Clone, Copy)]
struct Mode {
    /// Приложение подключается само: первая неудача — ещё не ошибка.
    patient: bool,
    /// VPN уже был включён (смена локации): нет сети — ждём её.
    ongoing: bool,
}

impl<P: Platform> Shared<P> {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn current(&self, generation: u64) -> bool {
        self.inner().generation == generation
    }

    /// Событие от сессии. Опоздавшая сессия (поколение сменилось) состояние не трогает.
    fn apply(&self, generation: u64, event: Event) {
        let mut inner = self.inner();
        if inner.generation == generation {
            inner.machine.apply(event);
        }
        drop(inner);
        self.changed.notify_all();
    }

    /// Подключиться не получилось. Если интернет закрыт, говорим и об этом.
    fn fail(&self, generation: u64, error: TunnelError) {
        let mut inner = self.inner();
        if inner.generation == generation {
            inner.machine.apply(Event::Failed(error));
            let armed = inner.armed;
            inner.machine.apply(Event::Blocked(armed));
        }
        drop(inner);
        self.changed.notify_all();
    }

    /// Восстановление затянулось: показываем, что интернет закрыт.
    fn tell_blocked(&self, generation: u64) {
        let mut inner = self.inner();
        if inner.generation == generation && inner.armed {
            inner.machine.apply(Event::Blocked(true));
        }
        drop(inner);
        self.changed.notify_all();
    }

    /// Ждёт `time`, команды, которая отменяет сессию, или `wake`. `false` — сессия отменена.
    fn sleep_until(&self, generation: u64, time: Duration, wake: impl Fn(&Inner) -> bool) -> bool {
        let deadline = Instant::now() + time;
        let mut inner = self.inner();
        loop {
            if inner.generation != generation {
                return false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || wake(&inner) {
                return true;
            }
            inner = self
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn sleep(&self, generation: u64, time: Duration) -> bool {
        self.sleep_until(generation, time, |_| false)
    }

    /// Будит тех, кто ждёт в `sleep_until`. Замок нужен: иначе разбудили бы того, кто ещё только
    /// собирается заснуть.
    fn nudge(&self) {
        drop(self.inner());
        self.changed.notify_all();
    }

    /// Спрашивает в соседнем потоке то, на что сеть может не отвечать секундами. Ответ появится в
    /// `Answer`.
    fn ask<T: Send + 'static>(
        self: &Arc<Self>,
        question: impl Fn(&P) -> T + Send + Sync + 'static,
    ) -> Answer<T> {
        let (question, answer) = (Arc::new(question), Answer::empty());
        let thread = {
            let (shared, question, answer) =
                (Arc::clone(self), Arc::clone(&question), answer.clone());
            std::thread::Builder::new()
                .name("ask".into())
                .spawn(move || {
                    answer.give(question(&shared.platform));
                    shared.nudge();
                })
        };
        if thread.is_err() {
            answer.give(question(&self.platform));
        }
        answer
    }

    /// Ждёт ответа на такой вопрос. «Отключить» не ждёт: ядро останавливается сразу. `None` —
    /// сессия отменена.
    fn aside<T: Send + 'static>(
        self: &Arc<Self>,
        generation: u64,
        question: impl Fn(&P) -> T + Send + Sync + 'static,
    ) -> Option<T> {
        let answer = self.ask(question);
        loop {
            if !self.sleep_until(generation, Duration::from_secs(60), |_| answer.ready()) {
                return None;
            }
            if let Some(answer) = answer.take() {
                return Some(answer);
            }
        }
    }

    /// Отправляет ещё один запрос через туннель, не дожидаясь прежних.
    fn enter(self: &Arc<Self>, race: &Arc<Race>) {
        let (shared, mine) = (Arc::clone(self), Arc::clone(race));
        race.running.fetch_add(1, Ordering::SeqCst);
        let thread = std::thread::Builder::new()
            .name("probe".into())
            .spawn(move || {
                // До запроса, а не после: иначе смену сети сразу после него никто бы не заметил.
                let seen = shared.ground();
                if shared.platform.probe() == Probe::Ok {
                    let mut won = mine.won.lock().unwrap_or_else(PoisonError::into_inner);
                    won.get_or_insert(seen);
                }
                mine.running.fetch_sub(1, Ordering::SeqCst);
                shared.nudge();
            });
        if thread.is_err() {
            race.running.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Меняется, когда сменилась сеть или компьютер проснулся.
    fn moment(&self) -> (u64, u64) {
        (self.platform.changes(), self.inner().wakes)
    }

    fn ground(&self) -> Ground {
        Ground {
            moment: self.moment(),
            others: self.platform.others(),
            place: self.platform.place(),
        }
    }

    /// Пауза между попытками. Сеть сменилась или компьютер проснулся — пробуем сразу.
    fn pause(&self, generation: u64, time: Duration) -> bool {
        let deadline = Instant::now() + time;
        let seen = self.moment();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.moment() != seen {
                return self.current(generation);
            }
            if !self.sleep(generation, left.min(self.timing.poll)) {
                return false;
            }
        }
    }

    fn stop(&self, generation: u64, core: &mut P::Core) {
        self.platform.open_spare(false);
        core.kill();
        self.platform.cleanup();
        self.apply(generation, Event::Split(None));
    }

    /// VPN не отвечает: адреса сайтов программам без VPN даёт запасной DNS.
    fn lost(&self, plan: &Plan) {
        if plan.detour {
            self.limp.store(true, Ordering::SeqCst);
            self.platform.open_spare(true);
        }
    }

    /// Пишет в журнал, почему не подключились: вывод, ответы, из которых он сделан, и что сказало
    /// само ядро. `found` пуст — ответов не дождались.
    fn explain(&self, core: &P::Core, found: Option<Option<Findings>>) {
        match found {
            None => {}
            Some(None) => self
                .platform
                .log(&format!("{MARK}адаптер VPN в Windows так и не появился")),
            Some(Some(found)) => {
                self.platform.log(&format!("{MARK}{}", found.verdict()));
                self.platform
                    .log(&format!("через VPN: {}", found.details()));
            }
        }
        // Предупреждения об устаревших настройках ядро пишет при каждом запуске: сбой не о них.
        let output = core.output();
        let said: Vec<&str> = output
            .iter()
            .map(String::as_str)
            .filter(|line| line.contains("[Warning]") || line.contains("[Error]"))
            .filter(|line| !line.contains("deprecated"))
            .collect();
        if let Some(last) = said.last() {
            self.platform.log(&format!(
                "ядро: предупреждений {}, последнее: {last}",
                said.len()
            ));
        }
    }

    /// VPN снова работает: запасной DNS молчит.
    fn recovered(&self) {
        self.limp.store(false, Ordering::SeqCst);
        self.retried.store(false, Ordering::SeqCst);
        self.platform.open_spare(false);
    }

    /// Сеть прежняя, а VPN так и не ожил. Вдруг застряло ядро: один раз за обрыв запускаем новое.
    fn stuck(&self, stirred: Option<Instant>) -> bool {
        let stuck = stirred.is_some_and(|at| at.elapsed() >= self.timing.noise)
            && !self.retried.swap(true, Ordering::SeqCst);
        if stuck {
            self.platform
                .log("VPN не ожил, а сеть прежняя: один раз перезапускаем ядро");
        }
        stuck
    }

    /// Выбор программ уже не тот, с которым работает ядро.
    fn moved(&self, plan: &Plan) -> bool {
        self.inner().apps != plan.choice
    }

    // ------------------------------------------------------------ Kill Switch

    /// Приводит правила Windows к желаемому. `refresh` — обновить и те, что уже стоят:
    /// у нового ядра новый адаптер.
    fn settle(&self, refresh: bool) -> Result<(), String> {
        let _filters = self.filters.lock().unwrap_or_else(PoisonError::into_inner);
        let (hold, armed) = {
            let inner = self.inner();
            (inner.hold, inner.armed)
        };
        let result = match (hold, armed) {
            (true, true) if !refresh => return Ok(()),
            (true, _) => self.platform.block(),
            (false, true) => self.platform.unblock(),
            (false, false) => return Ok(()),
        };
        let mut inner = self.inner();
        match &result {
            Ok(()) => {
                if armed != hold {
                    self.platform.log(if hold {
                        "Kill Switch: интернет мимо VPN закрыт"
                    } else {
                        "Kill Switch: блокировка снята"
                    });
                }
                inner.armed = hold;
                if !hold {
                    inner.machine.apply(Event::Blocked(false));
                }
            }
            Err(why) => {
                // Правил нет и не появилось: дальше считаем, что интернет открыт, как и есть.
                inner.hold &= armed;
                self.platform
                    .log(&format!("Kill Switch: правила не изменились ({why})"));
            }
        }
        drop(inner);
        self.changed.notify_all();
        result
    }

    /// VPN заработал: с этой секунды Kill Switch держит интернет закрытым для всего остального.
    /// «Защищено» — только после этого и вместе с проверкой, что настройку за это время
    /// не включили: иначе VPN работал бы без обещанной блокировки.
    fn protect(&self, generation: u64) -> Result<(), String> {
        loop {
            {
                let mut inner = self.inner();
                if inner.generation != generation {
                    return Ok(());
                }
                if inner.kill_switch {
                    inner.hold = true;
                }
            }
            self.settle(true)?;
            let now_ms = self.platform.now_ms();
            let mut inner = self.inner();
            if inner.generation != generation {
                return Ok(());
            }
            if inner.kill_switch && !inner.hold {
                continue;
            }
            inner.machine.apply(Event::Ready { now_ms });
            drop(inner);
            self.changed.notify_all();
            return Ok(());
        }
    }

    // ------------------------------------------------------------ подключение

    /// Запускает ядро и ждёт настоящего запроса через туннель. `early` — ответ сети, который
    /// спросили до запуска ядра.
    fn start(
        self: &Arc<Self>,
        generation: u64,
        plan: &Plan,
        early: Option<&Early>,
        clock: Option<&Clock>,
    ) -> Start<P::Core> {
        if !self.current(generation) {
            return Start::Cancelled;
        }
        let mut core = match self.platform.spawn(&plan.config) {
            Ok(core) => core,
            Err(why) => {
                self.platform.log(&format!("ядро не запустилось: {why}"));
                return Start::Failed(TunnelError::Broken);
            }
        };
        self.apply(generation, Event::Split(plan.split));
        let begun = Instant::now();
        let mut network: Option<Ground> = None;
        let mut stirred: Option<Instant> = None;
        let (mut told, mut let_in) = (false, false);
        let mut gate: Option<Answer<Gate>> = None;
        let mut check: Option<Answer<Option<Findings>>> = None;
        let race = Arc::new(Race::default());
        let mut sent: Option<Instant> = None;
        // VPN ответил: когда и что говорит дорога, которой адреса сайтов спрашивает Windows.
        let mut won: Option<(Duration, Answer<Option<Outcome>>)> = None;
        loop {
            if !self.current(generation) {
                self.stop(generation, &mut core);
                return Start::Cancelled;
            }
            if self.moved(plan) {
                self.stop(generation, &mut core);
                return Start::Again;
            }
            // Раньше проверки ядра: ответило и тут же упало — это уже сбой, а не неудачный запуск.
            if let Some(seen) = race.won() {
                let (took, windows) = won.get_or_insert_with(|| {
                    let took = begun.elapsed();
                    // Запасной DNS молчит, иначе он ответил бы вместо VPN.
                    self.recovered();
                    let windows = if plan.detour {
                        self.ask(P::windows_dns)
                    } else {
                        Answer::known(None)
                    };
                    (took, windows)
                });
                let gone = core.exited();
                if !gone && !windows.ready() {
                    if !self.sleep_until(generation, self.timing.poll, |_| windows.ready()) {
                        self.stop(generation, &mut core);
                        return Start::Cancelled;
                    }
                    continue;
                }
                if !gone && let Some(Some(Err(why))) = windows.take() {
                    self.platform.log(&format!(
                        "Windows не получает адреса сайтов через службу ({why}): пускаем её DNS прямо через VPN"
                    ));
                    return Start::Deaf(core);
                }
                let steps = clock.map_or_else(String::new, |clock| {
                    let (ready, turn) = (clock.ready.as_millis(), clock.turn.as_millis());
                    format!("подготовка {ready}, остановка прежнего ядра {turn}, ")
                });
                self.platform.log(&format!(
                    "время, мс: {steps}ядро и ответ через VPN {}{}",
                    took.as_millis(),
                    self.platform.probes()
                ));
                return Start::Ready(core, seen);
            }
            if core.exited() {
                self.platform.log(&format!(
                    "ядро завершилось при запуске: {}",
                    core.output().join(" | ")
                ));
                self.stop(generation, &mut core);
                return Start::Failed(TunnelError::Broken);
            }
            // Интернет закрыт, а VPN ещё не ответил. Программы без VPN этого не ждут: как только
            // появился новый адаптер, пускаем к нему. Остальные упрутся в ядро, а не выйдут мимо.
            let apart = plan.split.is_some() && self.inner().hold;
            if apart && !let_in && self.platform.adapter() {
                let_in = true;
                let _ = self.settle(true);
                // VPN не отвечал и до перезапуска: ждать снова, чтобы это понять, незачем.
                if self.limp.load(Ordering::SeqCst) {
                    self.platform.open_spare(true);
                }
            }
            if !told && begun.elapsed() >= self.timing.notice {
                told = true;
                self.lost(plan);
                self.tell_blocked(generation);
                let early = early
                    .and_then(|gate| *gate.lock().unwrap_or_else(PoisonError::into_inner))
                    .filter(|gate| *gate != Gate::Closed);
                // Пока сеть думает над ответом, запросы через туннель продолжаются.
                gate = Some(early.map_or_else(|| self.ask(P::gate), Answer::known));
                check = Some(self.ask(P::examine));
            }
            // Ответ через VPN важнее: сеть, которая просит войти, его бы не пропустила.
            let portal = gate.as_ref().and_then(Answer::take) == Some(Gate::Portal);
            if portal && race.won().is_none() {
                self.stop(generation, &mut core);
                return Start::Portal;
            }
            let late = begun.elapsed() >= self.timing.ready;
            if late && let Some(check) = check.take() {
                self.platform.log(&format!(
                    "запрос через туннель не прошёл за отведённое время{}",
                    self.platform.probes()
                ));
                self.explain(&core, check.take());
            }
            if late && !(apart && let_in) {
                self.stop(generation, &mut core);
                return Start::Failed(TunnelError::ServerDown);
            }
            // С выбором программ и закрытым интернетом ядро не останавливаем: через него выходят
            // программы без VPN. Но в новой сети пробуем запустить его заново. Считаем с этой
            // минуты, а не с запуска: появление нашего адаптера Windows тоже называет сменой сети.
            if late {
                let now = self.ground();
                let old = *network.get_or_insert(now);
                if now.moment != old.moment {
                    network = Some(now);
                }
                if now.others != old.others {
                    stirred.get_or_insert_with(Instant::now);
                }
                if now.differs(old) || self.stuck(stirred) {
                    self.stop(generation, &mut core);
                    return Start::Again;
                }
            }
            // Адаптер появляется в первые секунды: до него запросы отказывают сразу, и повторяем их
            // часто. Дальше быстрый отказ — это уже ответ сервера, и торопить его незачем. Запрос
            // молчит — следующий отправляем, не дожидаясь его.
            let step = if late {
                self.timing.gate
            } else if begun.elapsed() < self.timing.again * 4 {
                self.timing.quick
            } else {
                self.timing.poll
            };
            let running = race.running.load(Ordering::SeqCst);
            let pause = if running == 0 || late {
                step
            } else {
                self.timing.again
            };
            if running < RACERS && sent.is_none_or(|at| at.elapsed() >= pause) {
                sent = Some(Instant::now());
                self.enter(&race);
            }
            if !self.sleep_until(generation, step, |_| race.won().is_some()) {
                self.stop(generation, &mut core);
                return Start::Cancelled;
            }
        }
    }

    /// Проверки до того, как трогать работающее соединение.
    fn preflight(&self, source: &Secret<Value>, choice: &Choice) -> Result<Plan, TunnelError> {
        match self.platform.uplink() {
            Uplink::Ok => {}
            Uplink::Offline => {
                self.platform.log("нет сети");
                return Err(TunnelError::Offline);
            }
            Uplink::OtherVpn => {
                self.platform.log("включён другой VPN");
                return Err(TunnelError::OtherVpn);
            }
        }
        // Сначала базы: их выбирает `geo`, а `verify` сверяет уже выбранные.
        let mut geo = self
            .platform
            .geo()
            .and_then(|geo| self.platform.verify().map(|()| geo))
            .map_err(|why| {
                self.platform.log(&format!("ядро не в порядке: {why}"));
                TunnelError::Broken
            })?;
        let source = Secret::new(routing::apply(source.expose(), &self.app));
        loop {
            let prepared = prepare(
                source.expose(),
                prepare::Platform::Windows,
                &geo,
                &self.app.geo_aliases,
            )
            .map_err(|e| {
                self.platform.log(&format!("конфиг не подготовился: {e}"));
                TunnelError::ServerDown
            })?;
            for note in &prepared.notes {
                self.platform.log(&format!("геобазы: {note}"));
            }
            if let Some(plan) = self.split(prepared.config.expose(), choice) {
                match self.platform.test(&plan.config) {
                    Ok(()) => return Ok(plan),
                    Err(why) => self
                        .platform
                        .log(&format!("ядро не приняло конфиг с выбором программ: {why}")),
                }
            }
            let config = Secret::new(prepared.config.expose().to_string());
            let Err(why) = self.platform.test(&config) else {
                return Ok(Plan {
                    config,
                    choice: choice.clone(),
                    split: None,
                    programs: Vec::new(),
                    detour: false,
                });
            };
            self.platform.log(&format!("ядро не приняло конфиг: {why}"));
            geo = self.platform.spare_geo().ok_or(TunnelError::ServerDown)?;
            self.platform.log("пробуем со вшитыми геобазами");
        }
    }

    /// Конфиг, в котором программы разделены. `None` — делить нечего или нельзя: через VPN
    /// идут все.
    fn split(&self, config: &Value, choice: &Choice) -> Option<Plan> {
        if choice.apps.is_empty() {
            return None;
        }
        let (home, packages, spare) = (
            self.platform.home(),
            self.platform.packages(),
            // Через службу Windows ответов не получает: спрашивает прямо у раздела `dns`.
            (!self.straight.load(Ordering::SeqCst))
                .then(|| self.platform.spare())
                .flatten(),
        );
        let here = Here {
            home: &home,
            packages: &packages,
            spare: spare.as_ref(),
        };
        let mut config = config.clone();
        match split::apply(&mut config, choice, &here) {
            Ok(split) => split.map(|split| {
                let config = config.to_string();
                Plan {
                    choice: choice.clone(),
                    split: Some(split),
                    programs: split::programs(choice, &packages).0,
                    // Владелец мог настроить DNS сам, тогда служба не вмешивается.
                    detour: config.contains(split::SPARE_LINK_TAG),
                    config: Secret::new(config),
                }
            }),
            Err(why) => {
                self.platform
                    .log(&format!("выбор программ не действует: {why}"));
                None
            }
        }
    }

    /// Выбранная программа из Microsoft Store обновилась: у неё новая папка, о которой ядро
    /// не знает, и она пошла через VPN. В «Только выбранных» ей туда и надо.
    fn updated(&self, plan: &Plan) -> bool {
        plan.split.is_some()
            && plan.choice.mode == Choosing::Except
            && plan.choice.apps.iter().any(|id| !id.contains('\\'))
            && split::programs(&plan.choice, &self.platform.packages())
                .0
                .iter()
                .any(|program| !plan.programs.contains(program))
    }

    /// Готовый конфиг или `None`: сессия закончилась, и состояние уже сказало почему.
    fn config(
        &self,
        generation: u64,
        server: &str,
        source: &Secret<Value>,
        mode: Mode,
    ) -> Option<Plan> {
        loop {
            let result = {
                let _checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
                // Пока ждали очереди, пришла команда новее: проверять уже незачем.
                if !self.current(generation) {
                    return None;
                }
                self.platform.log(&format!("подключение: сервер {server}"));
                let choice = self.inner().apps.clone();
                self.preflight(source, &choice)
            };
            match result {
                Ok(plan) => return Some(plan),
                Err(TunnelError::Offline) if mode.patient || mode.ongoing => {
                    if !self.wait_network(generation)
                        || !self.sleep(generation, self.timing.backoff)
                    {
                        return None;
                    }
                }
                Err(error) => {
                    self.fail(generation, error);
                    return None;
                }
            }
        }
    }

    /// Спрашивает сеть в соседнем потоке, пока VPN ещё не включён: ядро со своими фильтрами
    /// такой запрос уже не пустит, а без него страницу входа не распознать.
    fn ask_early(self: &Arc<Self>) -> Early {
        let answer = Early::default();
        let (shared, slot) = (Arc::clone(self), Arc::clone(&answer));
        let _ = std::thread::Builder::new()
            .name("gate".into())
            .spawn(move || {
                let gate = shared.platform.gate();
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(gate);
            });
        answer
    }

    fn session(
        self: &Arc<Self>,
        generation: u64,
        server: &str,
        source: &Secret<Value>,
        mode: Mode,
    ) {
        let begun = Instant::now();
        // Новое подключение пробует дорогу через службу заново: то, что мешало, могли выключить.
        // Смена локации при включённом VPN — нет: лишний перезапуск ядра прервал бы связь.
        if !mode.ongoing {
            self.straight.store(false, Ordering::SeqCst);
        }
        let Some(mut plan) = self.config(generation, server, source, mode) else {
            return;
        };
        let ready = begun.elapsed();
        // Для нового конфига посреди сессии: нет сети — ждём её.
        let again = Mode {
            patient: true,
            ongoing: true,
        };
        // Прежняя сессия видит новое поколение, гасит своё ядро и отпускает замок.
        let _core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        let mut clock = Some(Clock {
            ready,
            turn: begun.elapsed().saturating_sub(ready),
        });
        // Интернет сейчас и так открыт: спросить сеть мимо VPN ничего не выдаст.
        let mut early = (!self.inner().hold).then(|| self.ask_early());
        // Неудача — ещё не повод сдаваться: VPN уже работал, или подключается само приложение.
        let mut keep = mode.patient;
        let mut failures = 0u32;
        // Чем объяснить человеку, если попытки кончатся.
        let mut last = TunnelError::ServerDown;
        let mut first = true;
        loop {
            // Перед каждым перезапуском файлы ядра и сеть проверяются заново.
            if !first {
                if let Err(why) = self.platform.verify() {
                    self.platform.log(&format!("ядро не в порядке: {why}"));
                    return self.fail(generation, TunnelError::Broken);
                }
                match self.platform.uplink() {
                    Uplink::Ok => {}
                    Uplink::Offline if keep || mode.ongoing => {
                        if !self.wait_network(generation) {
                            return;
                        }
                        failures = 0;
                    }
                    Uplink::Offline => return self.fail(generation, TunnelError::Offline),
                    Uplink::OtherVpn => {
                        self.platform.log("включён другой VPN");
                        return self.fail(generation, TunnelError::OtherVpn);
                    }
                }
            }
            first = false;
            // Выбор программ поменяли, пока ядро не работало.
            if self.moved(&plan) || self.updated(&plan) {
                match self.config(generation, server, source, again) {
                    Some(new) => plan = new,
                    None => return,
                }
            }
            let (gate, steps) = (early.take(), clock.take());
            let error = match self.start(generation, &plan, gate.as_ref(), steps.as_ref()) {
                Start::Cancelled => return,
                Start::Again => continue,
                Start::Portal => {
                    if !self.portal(generation, None) {
                        return;
                    }
                    keep = true;
                    failures = 0;
                    continue;
                }
                Start::Failed(error) => Some(error),
                Start::Deaf(mut core) => {
                    self.straight.store(true, Ordering::SeqCst);
                    let new = self.config(generation, server, source, again);
                    self.stop(generation, &mut core);
                    let Some(new) = new else { return };
                    plan = new;
                    continue;
                }
                Start::Ready(mut core, seen) => {
                    if self.protect(generation).is_err() {
                        // Обещали закрыть интернет и не смогли: не притворяемся, что защищено.
                        self.stop(generation, &mut core);
                        last = TunnelError::Broken;
                        Some(last)
                    } else {
                        keep = true;
                        last = TunnelError::ServerDown;
                        self.platform.log(&format!("подключено: сервер {server}"));
                        let up = Instant::now();
                        let end = self.guard(generation, &mut core, &plan, seen);
                        if matches!(end, End::Crashed) {
                            self.platform.log(&format!(
                                "ядро завершилось само: {}",
                                core.output().join(" | ")
                            ));
                        }
                        self.apply(generation, Event::CoreLost);
                        // Новый конфиг собираем, пока работает прежнее ядро: перерыв короче.
                        let new = matches!(end, End::Moved)
                            .then(|| self.config(generation, server, source, again));
                        self.stop(generation, &mut core);
                        match end {
                            End::Cancelled => {
                                self.platform.log("отключено");
                                return;
                            }
                            End::Moved => {
                                let Some(new) = new.flatten() else { return };
                                self.platform.log("выбор программ изменился");
                                plan = new;
                                failures = 0;
                                continue;
                            }
                            // Ядро, которое проходит проверку и тут же падает, — тоже неудача:
                            // иначе перезапуски не кончались бы никогда.
                            End::Crashed if up.elapsed() < self.timing.stable => {}
                            End::Crashed => failures = 0,
                            End::Stale => {
                                failures = 0;
                                continue;
                            }
                        }
                        None
                    }
                }
            };
            if let Some(error) = error {
                let offline = self.platform.uplink() == Uplink::Offline;
                if !(keep || offline && mode.ongoing) {
                    return self.fail(generation, error);
                }
                if offline {
                    // Виновата сеть, а не сервер: неудачей не считаем, а в начале круга её дождёмся.
                    if !self.sleep(generation, self.timing.backoff) {
                        return;
                    }
                    continue;
                }
                self.tell_blocked(generation);
            }
            failures += 1;
            if failures > self.timing.restarts && !self.inner().hold {
                self.platform.log("переподключиться не получилось");
                return self.fail(generation, last);
            }
            if failures > 1 {
                // Ядро падает раз за разом: паузы растут, а интернет закрыт.
                self.tell_blocked(generation);
            }
            let pause = self.timing.backoff * 2u32.saturating_pow((failures - 1).min(10));
            if !self.pause(generation, pause.min(self.timing.backoff_max)) {
                return;
            }
        }
    }

    // ------------------------------------------------------------ сеть

    /// Держит включённый VPN: следит за ядром и сетью. `seen` — состояние сети, в которой
    /// туннель точно работал.
    fn guard(
        self: &Arc<Self>,
        generation: u64,
        core: &mut P::Core,
        plan: &Plan,
        mut seen: Ground,
    ) -> End {
        // Пока подключались, DNS через туннель и не мог ответить.
        self.platform.spare_asked();
        let (mut probed, mut looked) = (Instant::now(), Instant::now());
        let mut choices = self.inner().choices;
        loop {
            if !self.sleep(generation, self.timing.poll) {
                return End::Cancelled;
            }
            if core.exited() {
                return End::Crashed;
            }
            if self.moved(plan) {
                return End::Moved;
            }
            // Без Kill Switch новое ядро на пару секунд открыло бы всех. Ради программы, которая
            // лишь зря идёт через VPN, этого не делаем, пока человек не зайдёт в «Приложения».
            let (hold, now) = {
                let inner = self.inner();
                (inner.hold, inner.choices)
            };
            let asked = std::mem::replace(&mut choices, now) != now;
            if asked || hold && looked.elapsed() >= self.timing.packages {
                looked = Instant::now();
                if self.updated(plan) {
                    return End::Moved;
                }
            }
            let doubt = if self.moment() != seen.moment {
                if !self.sleep(generation, self.timing.settle) {
                    return End::Cancelled;
                }
                let old = std::mem::replace(&mut seen, self.ground());
                // Без выбора программ перезапуск никому не мешает: связи и так нет ни у кого.
                if plan.split.is_none() || seen.differs(old) {
                    Doubt::Network
                } else if seen.others != old.others {
                    Doubt::Noise
                } else {
                    Doubt::Echo
                }
            } else if plan.split.is_some()
                && probed.elapsed() >= self.timing.suspect
                && self.platform.spare_asked()
            {
                // DNS мог и просто задуматься: не работает — это два раза подряд.
                let mut works = false;
                for pause in [true, false] {
                    match self.aside(generation, P::probe) {
                        None => return End::Cancelled,
                        Some(answer) => works = answer == Probe::Ok,
                    }
                    if works {
                        break;
                    }
                    if pause && !self.sleep(generation, self.timing.poll) {
                        return End::Cancelled;
                    }
                }
                probed = Instant::now();
                if works {
                    continue;
                }
                Doubt::Server
            } else {
                continue;
            };
            if let Some(end) = self.check(generation, core, plan, doubt) {
                return end;
            }
            probed = Instant::now();
        }
    }

    /// Сеть сменилась или компьютер проснулся: работает ли туннель. Ядро само переходит на новую
    /// сеть; пока оно живо, адаптер на месте и трафик мимо не идёт, поэтому сначала ждём его,
    /// а перезапускаем, только если не ожил. Если сеть та же, а пропал сервер, перезапуск не
    /// поможет, зато оставил бы без связи и программы без VPN: тогда просто ждём.
    /// `None` — всё в порядке.
    fn check(
        self: &Arc<Self>,
        generation: u64,
        core: &mut P::Core,
        plan: &Plan,
        mut doubt: Doubt,
    ) -> Option<End> {
        let mut ground = self.ground();
        let mut stirred = (doubt == Doubt::Noise).then(Instant::now);
        let mut told = false;
        let mut tell = || {
            if !std::mem::replace(&mut told, true) {
                self.apply(generation, Event::CoreLost);
            }
        };
        let mut failing: Option<Instant> = None;
        let mut asked = false;
        loop {
            if core.exited() {
                return Some(End::Crashed);
            }
            if self.moved(plan) {
                return Some(End::Moved);
            }
            if doubt != Doubt::Network && self.moment() != ground.moment {
                let old = std::mem::replace(&mut ground, self.ground());
                if ground.differs(old) {
                    doubt = Doubt::Network;
                    (failing, asked) = (None, false);
                } else if ground.others != old.others {
                    stirred.get_or_insert_with(Instant::now);
                }
            }
            if !self.platform.online() {
                tell();
                if !self.wait_network(generation) {
                    return Some(End::Cancelled);
                }
                doubt = Doubt::Network;
                (failing, asked) = (None, false);
                continue;
            }
            let Some(answer) = self.aside(generation, P::probe) else {
                return Some(End::Cancelled);
            };
            if answer == Probe::Ok {
                self.recovered();
                self.platform.spare_asked();
                let now_ms = self.platform.now_ms();
                self.apply(generation, Event::Ready { now_ms });
                return None;
            }
            tell();
            let since = *failing.get_or_insert_with(Instant::now);
            if doubt == Doubt::Server {
                self.lost(plan);
            }
            if !asked && since.elapsed() >= self.timing.notice {
                asked = true;
                self.lost(plan);
                self.tell_blocked(generation);
                let Some(gate) = self.aside(generation, P::gate) else {
                    return Some(End::Cancelled);
                };
                if gate == Gate::Portal {
                    if !self.portal(generation, Some(core)) {
                        return Some(End::Cancelled);
                    }
                    if core.exited() {
                        return Some(End::Stale);
                    }
                    (failing, asked) = (None, false);
                    continue;
                }
            }
            if doubt == Doubt::Network && since.elapsed() >= self.timing.recheck {
                self.platform
                    .log("туннель не ожил после смены сети: перезапускаем ядро");
                return Some(End::Stale);
            }
            if doubt != Doubt::Network && self.stuck(stirred) {
                return Some(End::Stale);
            }
            // Сервера нет давно: спрашиваем реже.
            let pause = if doubt != Doubt::Network && asked {
                self.timing.gate
            } else {
                self.timing.poll
            };
            if !self.sleep(generation, pause) {
                return Some(End::Cancelled);
            }
        }
    }

    /// Ждёт, пока появится сеть. `false` — сессия отменена.
    fn wait_network(&self, generation: u64) -> bool {
        if self.platform.online() {
            return self.current(generation);
        }
        self.platform.log("сети нет: ждём");
        self.apply(generation, Event::Waiting(Some(TunnelError::Offline)));
        self.apply(generation, Event::Blocked(false));
        loop {
            if !self.pause(generation, self.timing.offline) {
                return false;
            }
            if self.platform.online() {
                break;
            }
        }
        self.platform.log("сеть появилась");
        self.apply(generation, Event::Waiting(None));
        self.sleep(generation, self.timing.settle)
    }

    /// `false` — сессия отменена, и отметка уже не её: чужую не трогаем, иначе новая сессия
    /// считала бы, что интернет открыт для входа, и не поставила бы блокировку.
    fn mark_sign_in(&self, generation: u64, sign_in: SignIn) -> bool {
        let mut inner = self.inner();
        let current = inner.generation == generation;
        if current {
            inner.sign_in = sign_in;
        }
        drop(inner);
        self.changed.notify_all();
        current
    }

    /// Сеть просит войти на своей странице. Ждём, пока войдут. Если VPN уже защищал трафик
    /// (`core` работает или стоит блокировка), сеть открываем только по просьбе человека.
    /// `false` — сессия отменена. Ядро после входа может быть остановлено.
    fn portal(self: &Arc<Self>, generation: u64, mut core: Option<&mut P::Core>) -> bool {
        self.platform.log("сеть просит войти на своей странице");
        if !self.mark_sign_in(generation, SignIn::No) {
            return false;
        }
        self.apply(generation, Event::Waiting(Some(TunnelError::Portal)));
        // VPN уже защищал: после входа блокировка должна вернуться.
        let protecting = core.is_some() || self.inner().hold;
        let mut closed = 0;
        let mut opened: Option<Instant> = None;
        loop {
            if self.inner().sign_in == SignIn::Asked {
                if let Some(core) = core.take() {
                    self.stop(generation, core);
                }
                let current = {
                    let mut inner = self.inner();
                    let current = inner.generation == generation;
                    if current {
                        inner.paused = protecting;
                        inner.hold = false;
                    }
                    current
                };
                if !current {
                    return false;
                }
                let _ = self.settle(false);
                (opened, closed) = (Some(Instant::now()), 0);
                if !self.mark_sign_in(generation, SignIn::Open) {
                    return false;
                }
                self.platform
                    .log("VPN приостановлен, чтобы человек вошёл в сеть");
            }
            let Some(gate) = self.aside(generation, P::gate) else {
                return false;
            };
            match gate {
                Gate::Open => break,
                Gate::Portal => closed = 0,
                Gate::Closed => closed += 1,
            }
            // Пока человек входит, сеть может не отвечать, поэтому ждём дольше. Но не вечно:
            // проверка бывает закрыта и там, где уже вошли, а интернет всё это время открыт.
            let enough = match opened {
                Some(since) => closed >= SIGNING_CLOSED || since.elapsed() >= self.timing.signing,
                None => closed >= GATE_CLOSED,
            };
            if !self.platform.online() || enough {
                break;
            }
            if !self.sleep_until(generation, self.timing.gate, |inner| {
                inner.sign_in == SignIn::Asked
            }) {
                return false;
            }
        }
        {
            let mut inner = self.inner();
            if inner.generation != generation {
                return false;
            }
            inner.sign_in = SignIn::No;
            // Вместе с отметкой: иначе «Войти в сеть», нажатое в этот миг, потерялось бы.
            inner.machine.apply(Event::Waiting(None));
            inner.hold |= std::mem::take(&mut inner.paused) && inner.kill_switch;
        }
        self.changed.notify_all();
        let _ = self.settle(false);
        self.platform.log("вход в сеть закончен: продолжаем");
        true
    }
}

impl<P: Platform> Engine<P> {
    pub fn new(platform: P, app: AppConfig, timing: Timing) -> Self {
        // Прежняя служба упала при включённом Kill Switch: интернет закрыт до сих пор.
        // Не открываем его сами: приложение переподключится, а человек может снять блокировку.
        let blocked = platform.blocked();
        let mut machine = Machine::default();
        if blocked {
            platform.log("Kill Switch: найдена блокировка от прежнего запуска");
            machine.apply(Event::Blocked(true));
        }
        Self {
            shared: Arc::new(Shared {
                platform,
                app,
                timing,
                inner: Mutex::new(Inner {
                    machine,
                    generation: 0,
                    kill_switch: blocked,
                    hold: blocked,
                    armed: blocked,
                    sign_in: SignIn::No,
                    paused: false,
                    wakes: 0,
                    apps: Choice::default(),
                    choices: 0,
                }),
                changed: Condvar::new(),
                core: Mutex::new(()),
                checking: Mutex::new(()),
                filters: Mutex::new(()),
                limp: AtomicBool::new(false),
                straight: AtomicBool::new(false),
                retried: AtomicBool::new(false),
            }),
        }
    }

    pub fn platform(&self) -> &P {
        &self.shared.platform
    }

    pub fn status(&self) -> Status {
        self.shared.inner().machine.status().clone()
    }

    /// Ждёт, пока состояние станет новее `revision`, но не дольше `timeout`.
    pub fn wait_change(&self, revision: Option<u64>, timeout: Duration) -> Status {
        let deadline = Instant::now() + timeout;
        let mut inner = self.shared.inner();
        loop {
            let status = inner.machine.status();
            let left = deadline.saturating_duration_since(Instant::now());
            if Some(status.revision) != revision || left.is_zero() {
                return status.clone();
            }
            inner = self
                .shared
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn connect(&self, server: String, config: Secret<Value>, patient: bool) -> Response {
        if !valid_server_id(&server) {
            return Response::Error {
                code: RequestError::BadServer,
            };
        }
        if !config.expose().is_object() || prepare::file_field(config.expose()).is_some() {
            self.shared
                .platform
                .log("конфиг не принят: не объект или в нём путь к файлу");
            return Response::Error {
                code: RequestError::BadConfig,
            };
        }
        let (generation, mode) = {
            let mut inner = self.shared.inner();
            inner.generation += 1;
            inner.sign_in = SignIn::No;
            let ongoing = matches!(
                inner.machine.status().state,
                TunnelState::On | TunnelState::Reconnecting
            );
            // Человек входил в сеть и, не закончив, выбрал другую локацию: интернет был открыт
            // только для страницы входа.
            inner.hold |= std::mem::take(&mut inner.paused) && inner.kill_switch;
            inner.machine.apply(Event::Connect {
                server: server.clone(),
            });
            (inner.generation, Mode { patient, ongoing })
        };
        self.shared.changed.notify_all();
        let _ = self.shared.settle(false);
        let shared = Arc::clone(&self.shared);
        let spawned = std::thread::Builder::new()
            .name("session".into())
            .spawn(move || shared.session(generation, &server, &config, mode));
        if spawned.is_err() {
            self.shared.fail(generation, TunnelError::Broken);
        }
        Response::Ok
    }

    /// Отключиться и снять блокировку.
    pub fn disconnect(&self) {
        {
            let mut inner = self.shared.inner();
            inner.generation += 1;
            inner.hold = false;
            inner.sign_in = SignIn::No;
            inner.paused = false;
            inner.machine.apply(Event::Disconnect);
        }
        self.shared.changed.notify_all();
        if self.shared.settle(false).is_err() {
            // Интернет всё ещё закрыт: кнопка «Отключить блокировку» остаётся на месте.
            self.shared.inner().machine.apply(Event::Blocked(true));
            self.shared.changed.notify_all();
        }
    }

    /// Дождаться, пока ядро действительно остановится.
    fn wait_core(&self) {
        drop(
            self.shared
                .core
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    /// Остановка службы: отключиться, снять блокировку и дождаться остановки ядра.
    pub fn shutdown(&self) {
        self.disconnect();
        self.wait_core();
    }

    /// Компьютер выключается: остановить ядро, а блокировку не снимать, чтобы программы,
    /// которые ещё работают, не вышли в сеть мимо VPN. Перезагрузку она не переживает.
    pub fn halt(&self) {
        {
            let mut inner = self.shared.inner();
            inner.generation += 1;
            inner.machine.apply(Event::Disconnect);
        }
        self.shared.changed.notify_all();
        self.wait_core();
    }

    /// Компьютер проснулся: проверить туннель, не дожидаясь смены сети.
    pub fn wake(&self) {
        self.shared.inner().wakes += 1;
        self.shared.changed.notify_all();
    }

    fn set_kill_switch(&self, on: bool) -> Response {
        {
            let mut inner = self.shared.inner();
            inner.kill_switch = on;
            // Пока человек входит в сеть, интернет открыт для страницы входа: блокировку
            // поставит сессия, когда он войдёт.
            inner.hold = on
                && inner.sign_in != SignIn::Open
                && (inner.hold
                    || matches!(
                        inner.machine.status().state,
                        TunnelState::On | TunnelState::Reconnecting
                    ));
        }
        if self.shared.settle(false).is_ok() {
            return Response::Ok;
        }
        if on {
            let mut inner = self.shared.inner();
            inner.kill_switch = false;
            inner.hold = false;
        }
        Response::Error {
            code: RequestError::Broken,
        }
    }

    /// Какие программы идут через VPN. Работающая сессия увидит новый выбор сама и запустит
    /// ядро заново.
    fn set_apps(&self, choice: Choice) -> Response {
        if !choice.valid_programs() {
            self.shared
                .platform
                .log("выбор программ не принят: в списке не программы");
            return Response::Error {
                code: RequestError::BadApps,
            };
        }
        // Пусто в любом режиме значит одно: через VPN идут все. Ради этого связь не прерываем.
        let choice = if choice.apps.is_empty() {
            Choice::default()
        } else {
            choice
        };
        let mut inner = self.shared.inner();
        inner.apps = choice;
        inner.choices += 1;
        drop(inner);
        self.shared.changed.notify_all();
        Response::Ok
    }

    /// Человек готов войти в сеть: ждём, пока сессия приостановит VPN.
    fn sign_in(&self) -> Response {
        let deadline = Instant::now() + SIGN_IN_TIME;
        let mut inner = self.shared.inner();
        let generation = inner.generation;
        if inner.machine.status().error != Some(TunnelError::Portal) {
            return Response::Ok;
        }
        if inner.sign_in == SignIn::No {
            inner.sign_in = SignIn::Asked;
        }
        self.shared.changed.notify_all();
        while inner.generation == generation && inner.sign_in == SignIn::Asked {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // Интернет ещё закрыт: страница входа всё равно не откроется.
                return Response::Error {
                    code: RequestError::Broken,
                };
            }
            inner = self
                .shared
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Response::Ok
    }

    /// Команда из канала. `Watch`, `Version`, `Probe` и `Route` обрабатывает сам канал.
    pub fn handle(&self, request: Request) -> Response {
        match request {
            Request::Connect {
                server,
                config,
                patient,
            } => self.connect(server, config, patient),
            Request::Disconnect {} => {
                self.disconnect();
                Response::Ok
            }
            Request::SetKillSwitch { on } => self.set_kill_switch(on),
            Request::SetApps {
                mode,
                apps,
                helpers,
                apart,
            } => self.set_apps(Choice {
                mode,
                apps,
                helpers,
                apart,
            }),
            Request::SignIn {} => self.sign_in(),
            Request::Status {} | Request::Watch {} => Response::Status(self.status()),
            // `Route` и `MuteDns` в тестовой сборке обрабатывает канал, в настоящем релизе их нет.
            Request::Version {}
            | Request::Probe { .. }
            | Request::Route { .. }
            | Request::MuteDns { .. } => Response::Error {
                code: RequestError::Unsupported,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    use abs_core::state::TunnelState;
    use serde_json::json;

    use super::*;

    /// Что делает очередной запуск ядра.
    #[derive(Clone, Copy)]
    enum Run {
        /// Работает, запросы проходят.
        Works,
        /// Работает, но запросы не проходят.
        Silent,
        /// Сразу завершается.
        Dies,
        /// Проходит проверку и тут же падает.
        Flaps,
    }

    #[derive(Default)]
    struct FakeState {
        uplink: Option<Uplink>,
        /// Настоящей сети нет.
        offline: bool,
        /// Сеть просит войти.
        portal: bool,
        /// Туннель перестал отвечать, пока ядро живо.
        stale: bool,
        /// Правила Windows не ставятся и не снимаются.
        filters_fail: bool,
        /// Блокировка сейчас стоит.
        blocked: bool,
        /// Сеть сменится, пока ставятся правила: туннель уже проверен, но ещё не «Защищено».
        switch_on_block: bool,
        verify_fails: bool,
        test_fails: bool,
        plan: VecDeque<Run>,
        probe_ok: bool,
        /// Сколько молчит очередной запрос через туннель, прежде чем пропасть.
        hangs: VecDeque<Duration>,
        /// Сколько молчит сеть на вопрос, не просит ли она войти.
        gate_hangs: Duration,
        /// Текущее ядро падает сразу после удачной проверки.
        flaps: bool,
        /// Ядро не принимает конфиг с выбором программ.
        split_fails: bool,
        packages: Vec<Package>,
        spare_open: bool,
        spare_asked: bool,
        /// Адаптер нового ядра ещё не появился: Windows сообщит о нём как о смене сети.
        adapter_new: bool,
        /// Конфиг, с которым запущено последнее ядро.
        config: String,
        /// Что ответит разбор сбоя и дорога, которой спрашивает Windows.
        findings: Option<Findings>,
        windows_dns: Option<Outcome>,
        /// Сколько эта дорога молчит и спрашивали ли её.
        windows_hangs: Duration,
        windows_asked: bool,
        /// Флаг «убей текущее ядро снаружи».
        crash: Option<Arc<AtomicBool>>,
        log: Vec<String>,
    }

    #[derive(Default)]
    struct Fake {
        state: Mutex<FakeState>,
        alive: Arc<AtomicUsize>,
        max_alive: AtomicUsize,
        spawned: AtomicUsize,
        cleanups: AtomicUsize,
        tested: AtomicUsize,
        changes: AtomicUsize,
        place: AtomicUsize,
        others: AtomicUsize,
        blocks: AtomicUsize,
    }

    struct FakeCore {
        dead: Arc<AtomicBool>,
        alive: Arc<AtomicUsize>,
        killed: bool,
    }

    impl Core for FakeCore {
        fn exited(&mut self) -> bool {
            self.dead.load(Ordering::SeqCst)
        }
        fn kill(&mut self) {
            if !self.killed {
                self.killed = true;
                self.dead.store(true, Ordering::SeqCst);
                self.alive.fetch_sub(1, Ordering::SeqCst);
            }
        }
        fn output(&self) -> Vec<String> {
            vec!["fake".into()]
        }
    }

    impl Fake {
        fn state(&self) -> MutexGuard<'_, FakeState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }
        fn crash(&self) {
            if let Some(flag) = &self.state().crash {
                flag.store(true, Ordering::SeqCst);
            }
        }
        /// Меняет что-то в сети, и «Windows» об этом сообщает.
        fn network(&self, change: impl FnOnce(&mut FakeState)) {
            change(&mut self.state());
            self.place.fetch_add(1, Ordering::SeqCst);
            self.noise();
        }
        /// «Windows» сообщает о смене сети, а она прежняя.
        fn noise(&self) {
            self.others.fetch_add(1, Ordering::SeqCst);
            self.changes.fetch_add(1, Ordering::SeqCst);
        }
        /// «Windows» сообщает о нашем же адаптере.
        fn echo(&self) {
            self.changes.fetch_add(1, Ordering::SeqCst);
        }
        fn blocked_now(&self) -> bool {
            self.state().blocked
        }
        fn spawns(&self) -> usize {
            self.spawned.load(Ordering::SeqCst)
        }
    }

    impl Platform for Arc<Fake> {
        type Core = FakeCore;
        fn uplink(&self) -> Uplink {
            let state = self.state();
            state.uplink.unwrap_or(if state.offline {
                Uplink::Offline
            } else {
                Uplink::Ok
            })
        }
        fn online(&self) -> bool {
            !self.state().offline
        }
        fn changes(&self) -> u64 {
            u64::try_from(self.changes.load(Ordering::SeqCst)).unwrap_or(0)
        }
        fn others(&self) -> u64 {
            u64::try_from(self.others.load(Ordering::SeqCst)).unwrap_or(0)
        }
        fn place(&self) -> u64 {
            u64::try_from(self.place.load(Ordering::SeqCst)).unwrap_or(0)
        }
        fn gate(&self) -> Gate {
            let hang = self.state().gate_hangs;
            std::thread::sleep(hang);
            let state = self.state();
            match (state.offline, state.portal) {
                (true, _) => Gate::Closed,
                (false, true) => Gate::Portal,
                (false, false) => Gate::Open,
            }
        }
        fn block(&self) -> Result<(), String> {
            let mut state = self.state();
            if state.filters_fail {
                return Err("wfp".into());
            }
            state.blocked = true;
            self.blocks.fetch_add(1, Ordering::SeqCst);
            if std::mem::take(&mut state.switch_on_block) {
                state.stale = true;
                self.place.fetch_add(1, Ordering::SeqCst);
                self.noise();
            }
            Ok(())
        }
        fn unblock(&self) -> Result<(), String> {
            let mut state = self.state();
            if state.filters_fail {
                return Err("wfp".into());
            }
            state.blocked = false;
            Ok(())
        }
        fn blocked(&self) -> bool {
            self.blocked_now()
        }
        fn verify(&self) -> Result<(), String> {
            if self.state().verify_fails {
                return Err("sha".into());
            }
            Ok(())
        }
        fn geo(&self) -> Result<GeoBases, String> {
            Ok(GeoBases::default())
        }
        fn test(&self, config: &Secret<String>) -> Result<(), String> {
            assert!(
                config.expose().contains("abs-tun"),
                "в ядро уходит подготовленный конфиг"
            );
            self.tested.fetch_add(1, Ordering::SeqCst);
            // Настоящая проверка занимает заметное время.
            std::thread::sleep(Duration::from_millis(5));
            let split = config.expose().contains(split::DIRECT_TAG);
            if self.state().test_fails || split && self.state().split_fails {
                return Err("bad".into());
            }
            Ok(())
        }
        fn spawn(&self, config: &Secret<String>) -> Result<FakeCore, String> {
            assert!(config.expose().contains("abs-tun"));
            let run = self.state().plan.pop_front().unwrap_or(Run::Works);
            self.spawned.fetch_add(1, Ordering::SeqCst);
            let now = self.alive.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_alive.fetch_max(now, Ordering::SeqCst);
            let dead = Arc::new(AtomicBool::new(matches!(run, Run::Dies)));
            let mut state = self.state();
            state.config.clone_from(config.expose());
            state.probe_ok = matches!(run, Run::Works | Run::Flaps);
            // Новое ядро поднимает туннель уже в новой сети.
            state.stale = false;
            state.adapter_new = true;
            state.flaps = matches!(run, Run::Flaps);
            state.crash = Some(Arc::clone(&dead));
            Ok(FakeCore {
                dead,
                alive: Arc::clone(&self.alive),
                killed: false,
            })
        }
        fn probe(&self) -> Probe {
            let hang = self.state().hangs.pop_front();
            if let Some(hang) = hang {
                std::thread::sleep(hang);
                return Probe::NotYet;
            }
            let state = self.state();
            if state.probe_ok && !state.stale && !state.offline && !state.portal {
                if state.flaps
                    && let Some(flag) = &state.crash
                {
                    flag.store(true, Ordering::SeqCst);
                }
                Probe::Ok
            } else {
                Probe::NotYet
            }
        }
        fn examine(&self) -> Option<Findings> {
            self.state().findings.clone()
        }
        fn windows_dns(&self) -> Option<Outcome> {
            let hang = {
                let mut state = self.state();
                state.windows_asked = true;
                state.windows_hangs
            };
            std::thread::sleep(hang);
            let state = self.state();
            let detour = state.config.contains(split::SPARE_LINK_TAG);
            assert!(!state.spare_open, "запасной DNS ответил бы вместо VPN");
            state.windows_dns.clone().filter(|_| detour)
        }
        fn cleanup(&self) {
            self.cleanups.fetch_add(1, Ordering::SeqCst);
        }
        fn adapter(&self) -> bool {
            let up = self.alive.load(Ordering::SeqCst) > 0;
            if up && std::mem::take(&mut self.state().adapter_new) {
                self.echo();
            }
            up
        }
        fn home(&self) -> String {
            r"C:\Program Files\ABS VPN\".into()
        }
        fn packages(&self) -> Vec<Package> {
            self.state().packages.clone()
        }
        fn spare(&self) -> Option<Spare> {
            Some(Spare {
                port: 9,
                password: Secret::new("password".into()),
            })
        }
        fn open_spare(&self, open: bool) {
            self.state().spare_open = open;
        }
        fn spare_asked(&self) -> bool {
            std::mem::take(&mut self.state().spare_asked)
        }
        fn now_ms(&self) -> u64 {
            42
        }
        fn log(&self, message: &str) {
            self.state().log.push(message.to_string());
        }
    }

    fn timing() -> Timing {
        Timing {
            ready: Duration::from_millis(150),
            poll: Duration::from_millis(5),
            quick: Duration::from_millis(5),
            again: Duration::from_millis(10),
            backoff: Duration::from_millis(10),
            backoff_max: Duration::from_millis(20),
            restarts: 3,
            stable: Duration::from_secs(60),
            settle: Duration::from_millis(5),
            notice: Duration::from_millis(30),
            recheck: Duration::from_millis(60),
            noise: Duration::from_millis(600),
            gate: Duration::from_millis(5),
            signing: Duration::from_millis(400),
            offline: Duration::from_millis(10),
            suspect: Duration::from_millis(10),
            packages: Duration::from_millis(20),
        }
    }

    fn engine(fake: &Arc<Fake>) -> Engine<Arc<Fake>> {
        engine_with(fake, timing())
    }

    fn engine_with(fake: &Arc<Fake>, timing: Timing) -> Engine<Arc<Fake>> {
        let Ok(app) = AppConfig::bundled() else {
            panic!("bundled config")
        };
        Engine::new(Arc::clone(fake), app, timing)
    }

    fn connect(engine: &Engine<Arc<Fake>>, server: &str) -> Response {
        connect_as(engine, server, false)
    }

    fn connect_as(engine: &Engine<Arc<Fake>>, server: &str, patient: bool) -> Response {
        engine.handle(Request::Connect {
            server: server.into(),
            config: Secret::new(json!({
                "outbounds": [{ "protocol": "vless" }],
                "dns": { "servers": ["https://dns.google/dns-query"] },
            })),
            patient,
        })
    }

    fn kill_switch(engine: &Engine<Arc<Fake>>, on: bool) -> Response {
        engine.handle(Request::SetKillSwitch { on })
    }

    fn on(engine: &Engine<Arc<Fake>>) -> Status {
        wait(engine, |s| s.state == TunnelState::On)
    }

    /// Ждёт того, о чём состояние не говорит: например, строки в журнале.
    fn wait_for(done: impl Fn() -> bool) {
        let begun = Instant::now();
        while !done() {
            assert!(begun.elapsed() < Duration::from_secs(5), "не дождались");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Ждёт состояния, в котором `done` верно.
    fn wait(engine: &Engine<Arc<Fake>>, done: impl Fn(&Status) -> bool) -> Status {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut revision = None;
        loop {
            let status = engine.wait_change(revision, Duration::from_millis(200));
            if done(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "не дождались: {status:?}");
            revision = Some(status.revision);
        }
    }

    fn off_with(engine: &Engine<Arc<Fake>>, error: TunnelError) {
        let status = wait(engine, |s| s.state == TunnelState::Off);
        assert_eq!(status.error, Some(error));
    }

    #[test]
    fn connects_after_a_real_request_and_disconnects() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        assert_eq!(connect(&engine, "best"), Response::Ok);
        let status = wait(&engine, |s| s.state == TunnelState::On);
        assert_eq!(status.since, Some(42));
        assert_eq!(status.server.as_deref(), Some("best"));
        assert_eq!(fake.alive.load(Ordering::SeqCst), 1);

        engine.shutdown();
        assert_eq!(engine.status().state, TunnelState::Off);
        assert_eq!(engine.status().error, None);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0, "ядро остановлено");
        assert!(fake.cleanups.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn preflight_errors() {
        for (setup, error) in [
            (
                Box::new(|s: &mut FakeState| s.uplink = Some(Uplink::Offline))
                    as Box<dyn Fn(&mut FakeState)>,
                TunnelError::Offline,
            ),
            (
                Box::new(|s: &mut FakeState| s.uplink = Some(Uplink::OtherVpn)),
                TunnelError::OtherVpn,
            ),
            (
                Box::new(|s: &mut FakeState| s.verify_fails = true),
                TunnelError::Broken,
            ),
            (
                Box::new(|s: &mut FakeState| s.test_fails = true),
                TunnelError::ServerDown,
            ),
        ] {
            let fake = Arc::new(Fake::default());
            setup(&mut fake.state());
            let engine = engine(&fake);
            connect(&engine, "best");
            off_with(&engine, error);
            assert_eq!(
                fake.spawned.load(Ordering::SeqCst),
                0,
                "ядро не запускалось"
            );
        }
    }

    #[test]
    fn silent_tunnel_is_server_down_and_dead_core_is_broken() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Silent].into();
        let engine = engine(&fake);
        connect(&engine, "best");
        off_with(&engine, TunnelError::ServerDown);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);

        fake.state().plan = [Run::Dies].into();
        connect(&engine, "best");
        off_with(&engine, TunnelError::Broken);
        assert_eq!(
            fake.spawned.load(Ordering::SeqCst),
            2,
            "первое подключение не повторяем"
        );
    }

    /// Не подключились — в журнале вывод и ответы, из которых он сделан.
    #[test]
    fn a_failure_is_explained_in_the_log() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Silent, Run::Silent].into();
        let engine = engine(&fake);
        connect(&engine, "best");
        off_with(&engine, TunnelError::ServerDown);
        let said = |fake: &Arc<Fake>, text: &str| {
            let log = &fake.state().log;
            log.iter().filter(|line| line.contains(text)).count()
        };
        assert_eq!(
            said(&fake, "разбор: адаптер VPN в Windows так и не появился"),
            1
        );

        fake.state().findings = Some(Findings {
            dns: Some(Ok(())),
            site: Some(Err("TLS: соединение закрыто".into())),
            ..Findings::default()
        });
        connect(&engine, "best");
        // Ответы служба пишет второй строкой, сразу за выводом.
        wait_for(|| said(&fake, "сайт проверки — нет (TLS: соединение закрыто)") == 1);
        assert_eq!(said(&fake, "разбор: DNS через VPN отвечает"), 1);
        off_with(&engine, TunnelError::ServerDown);
    }

    /// VPN отвечает, а Windows через службу адресов сайтов не получает: «Защищено» — только когда её
    /// DNS пойдёт прямо через VPN. Выбор программ при этом действует.
    #[test]
    fn deaf_windows_gets_a_straight_road_to_dns() {
        let fake = Arc::new(Fake::default());
        fake.state().windows_dns = Some(Err("DNS: нет ответа".into()));
        let engine = engine(&fake);
        choose(&engine, Apps::Except, &[r"D:\Steam\"]);
        connect(&engine, "best");
        let status = on(&engine);
        assert_eq!(status.split, split_of(Apps::Except, 1));
        let roads = |fake: &Fake| {
            let config = &fake.state().config;
            [split::DIRECT_TAG, split::SPARE_LINK_TAG].map(|tag| config.contains(tag))
        };
        assert_eq!((fake.spawns(), roads(&fake)), (2, [true, false]));
        let told = |fake: &Fake| {
            let log = &fake.state().log;
            let line = "Windows не получает адреса сайтов через службу (DNS: нет ответа)";
            log.iter().filter(|l| l.contains(line)).count()
        };
        assert_eq!(told(&fake), 1);

        // Сменили локацию: дорогу помним, лишнего перезапуска нет.
        connect(&engine, "s2");
        wait(&engine, |s| {
            s.state == TunnelState::On && s.server.as_deref() == Some("s2")
        });
        assert_eq!((fake.spawns(), roads(&fake)), (3, [true, false]));

        // Помеху убрали и подключились заново: DNS снова идёт через службу.
        engine.disconnect();
        wait(&engine, |s| s.state == TunnelState::Off);
        fake.state().windows_dns = Some(Ok(()));
        connect(&engine, "best");
        on(&engine);
        assert_eq!((fake.spawns(), roads(&fake)), (4, [true, true]));
        assert_eq!(told(&fake), 1);
        assert_eq!(fake.max_alive.load(Ordering::SeqCst), 1);
        engine.shutdown();
    }

    /// Команду для живой проверки логика не знает: в настоящем релизе ответ будет таким.
    #[test]
    fn muting_dns_is_not_a_real_command() {
        let engine = engine(&Arc::new(Fake::default()));
        assert_eq!(
            engine.handle(Request::MuteDns { on: true }),
            Response::Error {
                code: RequestError::Unsupported
            }
        );
    }

    /// То же с Kill Switch: интернет закрыт и пока ядро меняется.
    #[test]
    fn straight_road_does_not_open_the_kill_switch() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        choose(&engine, Apps::Except, &[r"D:\Steam\"]);
        connect(&engine, "best");
        on(&engine);
        assert!(fake.blocked_now());
        fake.state().windows_dns = Some(Err("DNS: нет ответа".into()));
        fake.crash();
        wait_for(|| {
            assert!(fake.blocked_now(), "интернет открылся мимо VPN");
            fake.spawns() == 3 && engine.status().state == TunnelState::On
        });
        assert!(!fake.state().config.contains(split::SPARE_LINK_TAG));
        engine.shutdown();
    }

    /// Пока ждём дорогу DNS, «Отключить» действует сразу.
    #[test]
    fn slow_windows_dns_does_not_hold_the_button() {
        let fake = Arc::new(Fake::default());
        fake.state().windows_hangs = Duration::from_secs(2);
        let engine = engine(&fake);
        choose(&engine, Apps::Except, &[r"D:\Steam\"]);
        connect(&engine, "best");
        wait_for(|| fake.state().windows_asked);
        assert_ne!(engine.status().state, TunnelState::On);
        let begun = Instant::now();
        engine.disconnect();
        wait_for(|| fake.alive.load(Ordering::SeqCst) == 0);
        assert!(begun.elapsed() < Duration::from_secs(1));
        engine.shutdown();
    }

    #[test]
    fn crashed_core_is_restarted_and_timer_survives() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        let on = wait(&engine, |s| s.state == TunnelState::On);
        fake.crash();
        let again = wait(&engine, |s| {
            s.state == TunnelState::On && s.revision > on.revision
        });
        assert_eq!(again.since, on.since);
        assert_eq!(fake.spawned.load(Ordering::SeqCst), 2);
        assert_eq!(fake.max_alive.load(Ordering::SeqCst), 1);
        engine.shutdown();
    }

    #[test]
    fn gives_up_after_several_restarts() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Works, Run::Dies, Run::Silent, Run::Dies].into();
        let engine = engine(&fake);
        connect(&engine, "best");
        wait(&engine, |s| s.state == TunnelState::On);
        fake.crash();
        off_with(&engine, TunnelError::ServerDown);
        assert_eq!(fake.spawned.load(Ordering::SeqCst), 4);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
    }

    /// Ядро, которое каждый раз поднимается и сразу падает, не крутится бесконечно.
    #[test]
    fn gives_up_when_the_core_keeps_crashing_after_start() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Flaps; 10].into();
        let engine = engine(&fake);
        connect(&engine, "best");
        off_with(&engine, TunnelError::ServerDown);
        // Первый запуск и три перезапуска.
        assert_eq!(fake.spawned.load(Ordering::SeqCst), 4);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
    }

    /// Поток команд не запускает проверку конфига для каждой: устаревшие отбрасываются.
    #[test]
    fn a_burst_of_connects_ends_on_the_last_server() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        for i in 0..50 {
            connect(&engine, &format!("s{i}"));
        }
        let status = wait(&engine, |s| {
            s.state == TunnelState::On && s.server.as_deref() == Some("s49")
        });
        assert_eq!(status.error, None);
        assert_eq!(fake.max_alive.load(Ordering::SeqCst), 1);
        assert!(
            fake.tested.load(Ordering::SeqCst) < 50,
            "проверок меньше, чем команд"
        );
        engine.shutdown();
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn another_server_replaces_the_core_without_overlap() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        wait(&engine, |s| s.state == TunnelState::On);
        connect(&engine, "s1");
        let status = wait(&engine, |s| {
            s.state == TunnelState::On && s.server.as_deref() == Some("s1")
        });
        assert_eq!(status.error, None);
        assert_eq!(
            fake.max_alive.load(Ordering::SeqCst),
            1,
            "два ядра сразу не работают"
        );
        assert_eq!(fake.alive.load(Ordering::SeqCst), 1);
        engine.shutdown();
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn cancel_while_connecting_stops_the_core() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Silent].into();
        let Ok(app) = AppConfig::bundled() else {
            panic!("bundled config")
        };
        let engine = Engine::new(
            Arc::clone(&fake),
            app,
            Timing {
                ready: Duration::from_secs(30),
                ..timing()
            },
        );
        connect(&engine, "best");
        while fake.spawned.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
        engine.shutdown();
        assert_eq!(engine.status().state, TunnelState::Off);
        assert_eq!(engine.status().error, None);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
    }

    /// Первый запрос через туннель потерялся и молчит: следующий его не ждёт.
    #[test]
    fn a_lost_request_does_not_delay_the_connection() {
        let fake = Arc::new(Fake::default());
        fake.state().hangs = [Duration::from_secs(3); 2].into();
        let engine = engine_with(
            &fake,
            Timing {
                ready: Duration::from_secs(30),
                ..timing()
            },
        );
        let begun = Instant::now();
        connect(&engine, "best");
        on(&engine);
        assert!(begun.elapsed() < Duration::from_secs(1));
        assert_eq!(fake.spawns(), 1);
        engine.shutdown();
    }

    /// Не дождались ответа VPN и спросили саму сеть, а она молчит. VPN ответил — её больше не ждём.
    #[test]
    fn a_silent_network_does_not_delay_the_connection() {
        let fake = Arc::new(Fake::default());
        fake.state().hangs = [Duration::from_millis(80); RACERS].into();
        fake.state().gate_hangs = Duration::from_secs(3);
        let engine = engine_with(
            &fake,
            Timing {
                ready: Duration::from_secs(30),
                ..timing()
            },
        );
        let begun = Instant::now();
        connect(&engine, "best");
        on(&engine);
        assert!(begun.elapsed() >= timing().notice);
        assert!(begun.elapsed() < Duration::from_secs(1));
        engine.shutdown();
    }

    /// Сервер молчит — «Отключить» нажимают как раз тогда. Ядро останавливается сразу, а не когда
    /// запрос отчается: и пока подключаемся, и когда VPN уже работал.
    #[test]
    fn disconnect_does_not_wait_for_a_silent_server() {
        for worked in [false, true] {
            let fake = Arc::new(Fake::default());
            let slow = [Duration::from_secs(3); 20];
            let engine = engine_with(
                &fake,
                Timing {
                    ready: Duration::from_secs(30),
                    ..timing()
                },
            );
            if !worked {
                fake.state().hangs = slow.into();
            }
            connect(&engine, "best");
            if worked {
                on(&engine);
                fake.state().hangs = slow.into();
                fake.network(|_| {});
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while fake.state().hangs.len() == slow.len() || fake.spawns() == 0 {
                assert!(Instant::now() < deadline, "запрос не отправлен");
                std::thread::sleep(Duration::from_millis(2));
            }
            let begun = Instant::now();
            engine.shutdown();
            assert!(begun.elapsed() < Duration::from_secs(1), "{worked}");
            assert_eq!(engine.status().state, TunnelState::Off);
            assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn bad_requests_do_not_change_the_state() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        let bad_id = engine.handle(Request::Connect {
            server: "..\\evil".into(),
            config: Secret::new(json!({})),
            patient: false,
        });
        assert_eq!(
            bad_id,
            Response::Error {
                code: RequestError::BadServer
            }
        );
        for config in [
            json!("C:/config.json"),
            json!({ "outbounds": [{ "streamSettings": { "tlsSettings": { "masterKeyLog": "C:/x" } } }] }),
        ] {
            let response = engine.handle(Request::Connect {
                server: "best".into(),
                config: Secret::new(config),
                patient: false,
            });
            assert_eq!(
                response,
                Response::Error {
                    code: RequestError::BadConfig
                }
            );
        }
        // Kill Switch при выключенном VPN — только настройка: интернет остаётся открытым.
        assert_eq!(kill_switch(&engine, true), Response::Ok);
        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert!(!fake.blocked_now());
        assert_eq!(engine.status().revision, 0);
        // В журнале нет ни конфигов, ни адресов.
        assert!(
            fake.state()
                .log
                .iter()
                .all(|l| !l.contains("outbounds") && !l.contains("vless"))
        );
    }

    // ------------------------------------------------------------ Kill Switch

    #[test]
    fn kill_switch_closes_the_internet_only_after_the_vpn_worked() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Silent].into();
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        off_with(&engine, TunnelError::ServerDown);
        assert!(!fake.blocked_now(), "неудача не ломает интернет");
        assert!(!engine.status().blocked);

        connect(&engine, "best");
        assert!(!on(&engine).blocked);
        assert!(fake.blocked_now());
        engine.handle(Request::Disconnect {});
        assert!(!fake.blocked_now(), "«Отключить» открывает интернет сразу");
        engine.shutdown();
    }

    #[test]
    fn kill_switch_holds_while_the_core_is_down_and_never_gives_up() {
        let fake = Arc::new(Fake::default());
        let mut plan = vec![Run::Works];
        plan.extend([Run::Dies; 8]);
        fake.state().plan = plan.into();
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        let first = on(&engine);
        fake.crash();
        let held = wait(&engine, |s| s.blocked);
        assert_eq!(held.state, TunnelState::Reconnecting);
        assert_eq!(held.since, first.since);
        assert!(fake.blocked_now());
        // Больше трёх неудач подряд — и всё равно поднимается.
        let again = wait(&engine, |s| {
            s.state == TunnelState::On && s.revision > first.revision
        });
        assert!(!again.blocked);
        assert_eq!(again.since, first.since);
        assert_eq!(fake.spawns(), 10);
        // Правила обновились: у нового ядра новый адаптер.
        assert_eq!(fake.blocks.load(Ordering::SeqCst), 2);
        engine.shutdown();
        assert!(!fake.blocked_now(), "остановка службы снимает блокировку");
    }

    #[test]
    fn kill_switch_can_be_released_while_the_vpn_is_down() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [vec![Run::Works], vec![Run::Dies; 100]].concat().into();
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        fake.crash();
        wait(&engine, |s| s.blocked);
        engine.handle(Request::Disconnect {});
        assert!(!fake.blocked_now());
        let status = engine.status();
        assert_eq!((status.state, status.blocked), (TunnelState::Off, false));
        engine.shutdown();
    }

    #[test]
    fn kill_switch_can_be_toggled_while_connected() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        on(&engine);
        assert!(!fake.blocked_now());
        assert_eq!(kill_switch(&engine, true), Response::Ok);
        assert!(fake.blocked_now(), "действует сразу");
        assert_eq!(kill_switch(&engine, false), Response::Ok);
        assert!(!fake.blocked_now());
        assert_eq!(engine.status().state, TunnelState::On);
        // Не вышло — отвечаем ошибкой и не обещаем защиту.
        fake.state().filters_fail = true;
        assert_eq!(
            kill_switch(&engine, true),
            Response::Error {
                code: RequestError::Broken
            }
        );
        engine.shutdown();
    }

    #[test]
    fn vpn_is_not_reported_as_on_without_the_promised_block() {
        let fake = Arc::new(Fake::default());
        fake.state().filters_fail = true;
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        off_with(&engine, TunnelError::Broken);
        engine.shutdown();
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn dead_location_keeps_the_internet_closed_until_the_human_decides() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Works, Run::Silent, Run::Works].into();
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        connect(&engine, "s1");
        off_with(&engine, TunnelError::ServerDown);
        assert!(engine.status().blocked && fake.blocked_now());
        // Другая локация работает: блокировка остаётся, но уже незаметно.
        connect(&engine, "s2");
        assert!(!on(&engine).blocked);
        assert!(fake.blocked_now());
        engine.shutdown();
        assert!(!fake.blocked_now());
    }

    #[test]
    fn block_left_by_a_crashed_service_is_found_and_released() {
        let fake = Arc::new(Fake::default());
        fake.state().blocked = true;
        let engine = engine(&fake);
        let status = engine.status();
        assert_eq!((status.state, status.blocked), (TunnelState::Off, true));
        engine.handle(Request::Disconnect {});
        assert!(!fake.blocked_now());
        assert!(!engine.status().blocked);

        // Или приложение подключается заново: интернет закрыт до самого «Защищено» и после.
        fake.state().blocked = true;
        let engine = self::engine(&fake);
        kill_switch(&engine, true);
        assert!(fake.blocked_now());
        connect_as(&engine, "best", true);
        assert!(!on(&engine).blocked);
        assert!(fake.blocked_now());
        // Kill Switch выключили в настройках — блокировки больше нет.
        kill_switch(&engine, false);
        assert!(!fake.blocked_now());
        engine.shutdown();
    }

    #[test]
    fn failed_release_stays_visible() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        fake.state().filters_fail = true;
        engine.handle(Request::Disconnect {});
        assert!(engine.status().blocked, "интернет закрыт — говорим об этом");
        fake.state().filters_fail = false;
        engine.handle(Request::Disconnect {});
        assert!(!engine.status().blocked && !fake.blocked_now());
        engine.shutdown();
    }

    #[test]
    fn power_off_keeps_the_block() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        engine.halt();
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
        assert!(fake.blocked_now());
    }

    // ------------------------------------------------------------ сеть

    #[test]
    fn lost_network_is_awaited_with_the_same_core() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        let first = on(&engine);
        fake.network(|s| s.offline = true);
        let waiting = wait(&engine, |s| s.error == Some(TunnelError::Offline));
        assert_eq!(waiting.state, TunnelState::Reconnecting);
        assert_eq!(waiting.since, first.since);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(fake.alive.load(Ordering::SeqCst), 1, "адаптер остаётся");
        fake.network(|s| s.offline = false);
        let again = wait(&engine, |s| {
            s.state == TunnelState::On && s.revision > first.revision
        });
        assert_eq!((again.since, again.error), (first.since, None));
        assert_eq!(fake.spawns(), 1);
        engine.shutdown();
    }

    /// Смена сети без Kill Switch: неудачи не копятся, иначе после трёх VPN бы выключился.
    #[test]
    fn ten_network_switches_end_connected() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        let mut last = on(&engine);
        for i in 0..10 {
            fake.network(|s| s.offline = true);
            wait(&engine, |s| s.state == TunnelState::Reconnecting);
            // Каждый второй раз ядро само в новую сеть не переходит.
            fake.network(|s| {
                s.offline = false;
                s.stale = i % 2 == 0;
            });
            last = wait(&engine, |s| {
                s.state == TunnelState::On && s.revision > last.revision
            });
        }
        assert_eq!(fake.spawns(), 6, "перезапускаем, только если не ожило");
        assert_eq!(fake.max_alive.load(Ordering::SeqCst), 1);
        assert_eq!(last.since, Some(42));
        engine.shutdown();
    }

    /// Сеть сменилась между удачной проверкой и «Защищено»: раньше служба этого не замечала.
    #[test]
    fn network_switch_right_after_connecting_is_noticed() {
        let fake = Arc::new(Fake::default());
        fake.state().switch_on_block = true;
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        let first = on(&engine);
        wait(&engine, |s| {
            s.state == TunnelState::On && s.revision > first.revision
        });
        assert_eq!(fake.spawns(), 2);
        engine.shutdown();
    }

    #[test]
    fn healthy_tunnel_is_left_alone_when_the_network_changes() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        let first = on(&engine);
        for _ in 0..5 {
            fake.network(|_| {});
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(engine.status().revision, first.revision);
        assert_eq!(fake.spawns(), 1);
        engine.shutdown();
    }

    #[test]
    fn stale_tunnel_is_restarted_after_sleep() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        let first = on(&engine);
        fake.state().stale = true;
        engine.wake();
        wait(&engine, |s| {
            s.state == TunnelState::On && s.revision > first.revision
        });
        assert_eq!(fake.spawns(), 2);
        engine.shutdown();
    }

    /// Запуск вместе с Windows: Wi-Fi ещё не подключился, а потом сервер отвечает не сразу.
    #[test]
    fn patient_connect_waits_for_the_network() {
        let fake = Arc::new(Fake::default());
        fake.state().offline = true;
        fake.state().plan = [Run::Silent, Run::Works].into();
        let engine = engine(&fake);
        connect_as(&engine, "best", true);
        let waiting = wait(&engine, |s| s.error == Some(TunnelError::Offline));
        assert_eq!(waiting.state, TunnelState::Connecting);
        assert_eq!(fake.spawns(), 0);
        fake.network(|s| s.offline = false);
        assert_eq!(on(&engine).error, None);
        assert_eq!(fake.spawns(), 2);
        engine.shutdown();

        // Бесконечно подключаться само приложение не будет.
        fake.state().plan = [Run::Silent; 10].into();
        connect_as(&engine, "best", true);
        off_with(&engine, TunnelError::ServerDown);
        engine.shutdown();
    }

    #[test]
    fn another_location_without_a_network_waits_too() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        on(&engine);
        fake.network(|s| s.offline = true);
        wait(&engine, |s| s.error == Some(TunnelError::Offline));
        connect(&engine, "s1");
        wait(&engine, |s| {
            s.server.as_deref() == Some("s1") && s.error == Some(TunnelError::Offline)
        });
        fake.network(|s| s.offline = false);
        assert_eq!(on(&engine).server.as_deref(), Some("s1"));
        engine.shutdown();
    }

    // ------------------------------------------------------------ вход в сеть на её странице

    #[test]
    fn first_connect_behind_a_portal_waits_and_connects() {
        let fake = Arc::new(Fake::default());
        fake.state().portal = true;
        let engine = engine(&fake);
        connect(&engine, "best");
        let waiting = wait(&engine, |s| s.error == Some(TunnelError::Portal));
        assert_eq!(waiting.state, TunnelState::Connecting);
        assert_eq!(
            fake.alive.load(Ordering::SeqCst),
            0,
            "страницу входа можно открыть сразу"
        );
        // Человек вошёл через окно Windows, а не через нашу кнопку.
        fake.network(|s| s.portal = false);
        assert_eq!(on(&engine).error, None);
        engine.shutdown();
    }

    #[test]
    fn sign_in_pauses_the_vpn_and_brings_the_block_back() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        let first = on(&engine);
        fake.network(|s| s.portal = true);
        wait(&engine, |s| s.error == Some(TunnelError::Portal));
        std::thread::sleep(Duration::from_millis(50));
        assert!(fake.blocked_now(), "без спроса ничего не открываем");
        assert_eq!(fake.alive.load(Ordering::SeqCst), 1);

        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert!(!fake.blocked_now(), "к ответу страница уже доступна");
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
        assert!(!engine.status().blocked);
        assert_eq!(engine.status().error, Some(TunnelError::Portal));

        fake.network(|s| s.portal = false);
        let again = wait(&engine, |s| {
            s.state == TunnelState::On && s.revision > first.revision
        });
        assert_eq!(again.since, first.since);
        assert!(fake.blocked_now(), "после входа снова под защитой");
        engine.shutdown();
        assert!(!fake.blocked_now());
    }

    /// Приложение перезапустилось, пока человек входит в сеть, и снова прислало настройку:
    /// страница входа не должна закрыться, а блокировка — потеряться.
    #[test]
    fn kill_switch_setting_does_not_close_the_sign_in_page() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        let first = on(&engine);
        fake.network(|s| s.portal = true);
        wait(&engine, |s| s.error == Some(TunnelError::Portal));
        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert_eq!(kill_switch(&engine, true), Response::Ok);
        assert!(!fake.blocked_now());
        fake.network(|s| s.portal = false);
        wait(&engine, |s| {
            s.state == TunnelState::On && s.revision > first.revision
        });
        assert!(fake.blocked_now());
        engine.shutdown();
    }

    /// Начали входить в сеть и передумали: выбрали другую локацию. Интернет был открыт только
    /// для страницы входа, поэтому снова закрывается, а кнопка входа работает и дальше.
    #[test]
    fn another_location_during_sign_in_closes_the_internet_again() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        fake.network(|s| s.portal = true);
        wait(&engine, |s| s.error == Some(TunnelError::Portal));
        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert!(!fake.blocked_now());
        connect(&engine, "s1");
        assert!(fake.blocked_now(), "к ответу интернет уже закрыт");
        wait(&engine, |s| {
            s.server.as_deref() == Some("s1") && s.error == Some(TunnelError::Portal)
        });
        assert!(fake.blocked_now());
        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert!(!fake.blocked_now());
        fake.network(|s| s.portal = false);
        assert_eq!(on(&engine).server.as_deref(), Some("s1"));
        assert!(fake.blocked_now());
        // Настройка включённого VPN после этого действует как обычно.
        kill_switch(&engine, false);
        assert!(!fake.blocked_now());
        kill_switch(&engine, true);
        assert!(fake.blocked_now());
        engine.shutdown();
    }

    /// Служба упала и вернулась с закрытым интернетом, а сеть за это время попросила войти.
    /// Первое же подключение ещё не «Защищено», но блокировка после входа обязана вернуться.
    #[test]
    fn leftover_block_survives_a_sign_in_and_another_location() {
        let fake = Arc::new(Fake::default());
        fake.state().blocked = true;
        fake.state().portal = true;
        let engine = engine(&fake);
        assert!(engine.status().blocked);
        kill_switch(&engine, true);
        connect(&engine, "best");
        wait(&engine, |s| s.error == Some(TunnelError::Portal));
        assert!(fake.blocked_now());
        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert!(!fake.blocked_now());
        fake.network(|s| s.portal = false);
        fake.state().plan = [Run::Silent; 40].into();
        connect(&engine, "s1");
        assert!(fake.blocked_now(), "вход прерван: интернет снова закрыт");
        let failed = wait(&engine, |s| s.state == TunnelState::Off);
        assert!(failed.blocked, "локация не ответила, а интернет открылся");
        engine.disconnect();
        assert!(!fake.blocked_now());
        engine.shutdown();
    }

    /// Нажали «Войти в сеть» и забыли: интернет мимо VPN не остаётся открытым навсегда.
    #[test]
    fn sign_in_does_not_keep_the_internet_open_forever() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        fake.network(|s| s.portal = true);
        wait(&engine, |s| s.error == Some(TunnelError::Portal));
        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert!(!fake.blocked_now());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !fake.blocked_now() {
            assert!(Instant::now() < deadline, "блокировка не вернулась");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Сеть всё ещё просит войти: спрашиваем снова, и кнопка снова работает.
        wait(&engine, |s| s.error == Some(TunnelError::Portal));
        assert_eq!(engine.handle(Request::SignIn {}), Response::Ok);
        assert!(!fake.blocked_now());
        engine.shutdown();
    }

    /// Правила не ставятся, а подключается само приложение: не крутимся вечно и не обещаем
    /// защиту, которой нет.
    #[test]
    fn broken_filters_end_with_an_error_even_without_a_human() {
        let fake = Arc::new(Fake::default());
        fake.state().filters_fail = true;
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect_as(&engine, "best", true);
        off_with(&engine, TunnelError::Broken);
        assert_eq!(fake.spawns(), 4);
        // Сбой прошёл, приложение повторило настройку: выключенный VPN интернет не закрывает.
        fake.state().filters_fail = false;
        assert_eq!(kill_switch(&engine, true), Response::Ok);
        assert!(!fake.blocked_now());
        engine.shutdown();
    }

    #[test]
    fn core_that_keeps_falling_says_the_internet_is_closed() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        fake.state().plan = [Run::Flaps; 40].into();
        fake.crash();
        wait(&engine, |s| {
            s.blocked && s.state == TunnelState::Reconnecting
        });
        engine.shutdown();
        assert!(!fake.blocked_now());
    }

    #[test]
    fn sign_in_can_be_cancelled() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, true);
        connect(&engine, "best");
        on(&engine);
        fake.network(|s| s.portal = true);
        wait(&engine, |s| s.error == Some(TunnelError::Portal));
        engine.handle(Request::SignIn {});
        engine.shutdown();
        let status = engine.status();
        assert_eq!((status.state, status.error), (TunnelState::Off, None));
        assert!(!fake.blocked_now());
    }

    // ------------------------------------------------------------ «Приложения»

    use abs_core::apps::Mode as Apps;

    const STEAM: &str = r"D:\Steam\";
    const BANK: &str = "Bank_8wekyb3d8bbwe";

    fn choose(engine: &Engine<Arc<Fake>>, mode: Apps, apps: &[&str]) -> Response {
        engine.handle(Request::SetApps {
            mode,
            apps: apps.iter().map(ToString::to_string).collect(),
            helpers: [].into(),
            apart: [].into(),
        })
    }

    fn package(path: &str) -> Package {
        Package {
            path: path.into(),
            real: None,
        }
    }

    fn split_of(mode: Apps, count: u32) -> Option<Split> {
        Some(Split { mode, count })
    }

    /// Ждёт, пока в поддельной Windows `done` станет верно.
    fn wait_fake(fake: &Fake, done: impl Fn(&FakeState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&fake.state()) {
            assert!(Instant::now() < deadline, "не дождались");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Дольше любого из сроков в `timing`, после которых ядро перезапускали бы.
    fn long() {
        std::thread::sleep(Duration::from_millis(400));
    }

    /// VPN включён, выбор программ действует.
    fn with_steam(kill: bool) -> (Arc<Fake>, Engine<Arc<Fake>>) {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        kill_switch(&engine, kill);
        assert_eq!(choose(&engine, Apps::Except, &[STEAM]), Response::Ok);
        connect(&engine, "best");
        assert_eq!(on(&engine).split, split_of(Apps::Except, 1));
        (fake, engine)
    }

    #[test]
    fn the_choice_reaches_the_core_and_the_status() {
        let (fake, engine) = with_steam(false);
        assert!(fake.state().config.contains("D:/Steam/"));
        assert!(!fake.state().spare_open);
        engine.disconnect();
        assert_eq!(engine.status().split, None);
        // Пустой список — через VPN идут все, конфиг обычный.
        choose(&engine, Apps::Only, &[]);
        connect(&engine, "best");
        assert_eq!(on(&engine).split, None);
        assert!(!fake.state().config.contains(split::DIRECT_TAG));
        engine.shutdown();
    }

    #[test]
    fn a_new_choice_applies_at_once_and_keeps_the_timer() {
        let (fake, engine) = with_steam(true);
        let since = engine.status().since;
        // Тот же выбор ещё раз — не повод прерывать связь.
        choose(&engine, Apps::Except, &[STEAM]);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(fake.spawns(), 1);
        choose(&engine, Apps::Only, &[STEAM, r"D:\Tools\app.exe"]);
        let status = wait(&engine, |s| {
            s.state == TunnelState::On && s.split == split_of(Apps::Only, 2)
        });
        assert_eq!(status.since, since);
        assert_eq!(status.server.as_deref(), Some("best"));
        assert!(fake.blocked_now(), "интернет между двумя ядрами закрыт");
        choose(&engine, Apps::Only, &[]);
        wait(&engine, |s| s.state == TunnelState::On && s.split.is_none());
        assert_eq!(fake.spawns(), 3);
        assert_eq!(fake.max_alive.load(Ordering::SeqCst), 1);
        engine.shutdown();
    }

    #[test]
    fn an_empty_choice_is_the_same_in_both_modes() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        on(&engine);
        choose(&engine, Apps::Only, &[]);
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(fake.spawns(), 1);
        engine.shutdown();
    }

    /// Помощники и игры внутри Steam доходят до ядра, а в счёт идут только выбранные программы.
    #[test]
    fn helpers_reach_the_core_but_are_not_counted() {
        let (fake, engine) = with_steam(false);
        let ask = |apart: &str| {
            engine.handle(Request::SetApps {
                mode: Apps::Except,
                apps: [STEAM.to_string()].into(),
                helpers: [r"C:\Users\U\AppData\Local\Steam\".to_string()].into(),
                apart: [apart.to_string()].into(),
            })
        };
        assert_eq!(
            ask(r"D:\Other\common\"),
            Response::Error {
                code: RequestError::BadApps
            }
        );
        assert_eq!(ask(r"D:\Steam\steamapps\common\"), Response::Ok);
        wait_fake(&fake, |s| {
            s.config.contains("C:/Users/U/AppData/Local/Steam/")
                && s.config.contains("D:/Steam/steamapps/common/")
        });
        assert_eq!(on(&engine).split, split_of(Apps::Except, 1));
        engine.shutdown();
    }

    #[test]
    fn a_strange_choice_is_refused() {
        let (fake, engine) = with_steam(false);
        for bad in [
            r"C:\Windows\",
            r"C:\",
            r"..\app.exe",
            "xray",
            "org.example.app",
        ] {
            assert_eq!(
                choose(&engine, Apps::Except, &[bad]),
                Response::Error {
                    code: RequestError::BadApps
                },
                "{bad}"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(engine.status().split, split_of(Apps::Except, 1));
        assert_eq!(fake.spawns(), 1);
        engine.shutdown();
    }

    /// Ядро не приняло наши правила: VPN всё равно включается, но для всех.
    #[test]
    fn without_working_rules_everyone_goes_through_the_vpn() {
        let fake = Arc::new(Fake::default());
        fake.state().split_fails = true;
        let engine = engine(&fake);
        choose(&engine, Apps::Only, &[STEAM]);
        connect(&engine, "best");
        assert_eq!(on(&engine).split, None);
        assert!(!fake.state().config.contains(split::DIRECT_TAG));
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(fake.spawns(), 1);
        engine.shutdown();
    }

    /// Пропал VPN-сервер: ядро работает дальше, и программы без VPN остаются на связи.
    #[test]
    fn lost_server_leaves_programs_without_the_vpn_online() {
        let (fake, engine) = with_steam(true);
        let since = engine.status().since;
        // DNS один раз задумался: это ещё не обрыв.
        let revision = engine.status().revision;
        std::thread::sleep(timing().suspect);
        fake.state().spare_asked = true;
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(engine.status().revision, revision);

        fake.state().stale = true;
        fake.state().spare_asked = true;
        wait(&engine, |s| {
            s.state == TunnelState::Reconnecting && s.blocked
        });
        wait_fake(&fake, |s| s.spare_open);
        long();
        assert_eq!(fake.spawns(), 1, "ядро не перезапускали");
        assert_eq!(engine.status().split, split_of(Apps::Except, 1));

        fake.state().stale = false;
        let status = on(&engine);
        assert_eq!((status.since, status.blocked), (since, false));
        assert!(
            !fake.state().spare_open,
            "VPN работает: запасной DNS молчит"
        );
        engine.shutdown();
    }

    /// Живая проверка 27.12.2026: сервер молчал, Windows сообщила о какой-то мелочи, служба
    /// перезапустила ядро, и программы без VPN на несколько секунд остались без связи.
    #[test]
    fn windows_noise_does_not_cut_programs_without_the_vpn() {
        let (fake, engine) = with_steam(true);
        fake.state().stale = true;
        fake.noise();
        wait(&engine, |s| s.blocked);
        wait_fake(&fake, |s| s.spare_open);
        long();
        assert_eq!(fake.spawns(), 1, "ядро не перезапускали");
        // Ядро могло и правда застрять: один раз всё же пробуем новое, но не сразу.
        fake.state().plan = [Run::Silent].into();
        let deadline = Instant::now() + Duration::from_secs(5);
        while fake.spawns() < 2 {
            assert!(Instant::now() < deadline, "ядро не перезапустилось");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Не помогло — значит, дело в сервере: сколько бы Windows ни шумела, больше не трогаем.
        for _ in 0..5 {
            fake.noise();
            std::thread::sleep(timing().noise / 3);
        }
        assert_eq!(fake.spawns(), 2);
        engine.shutdown();
    }

    /// Сообщения о нашем же адаптере, который только что создали, — не повод для перезапуска.
    #[test]
    fn our_own_adapter_is_not_a_network_change() {
        let (fake, engine) = with_steam(true);
        fake.state().stale = true;
        fake.echo();
        wait(&engine, |s| s.blocked);
        wait_fake(&fake, |s| s.spare_open);
        std::thread::sleep(timing().noise * 2);
        assert_eq!(fake.spawns(), 1);
        fake.state().stale = false;
        on(&engine);
        engine.shutdown();
    }

    /// Сеть и правда другая — ждём недолго. Без выбора программ беречь некого.
    #[test]
    fn stuck_core_is_restarted_soon_when_the_network_changes() {
        for (split, real) in [(true, true), (false, false)] {
            let fake = Arc::new(Fake::default());
            let engine = engine(&fake);
            if split {
                choose(&engine, Apps::Except, &[STEAM]);
            }
            connect(&engine, "best");
            on(&engine);
            let begun = Instant::now();
            fake.state().stale = true;
            if real {
                fake.network(|_| {})
            } else {
                fake.noise()
            }
            while fake.spawns() < 2 {
                assert!(begun.elapsed() < timing().noise, "{split} {real}");
                std::thread::sleep(Duration::from_millis(2));
            }
            on(&engine);
            engine.shutdown();
        }
    }

    /// VPN не отвечал и до перезапуска: запасной DNS нужен сразу, а не через `notice`.
    #[test]
    fn spare_dns_opens_at_once_after_a_restart() {
        let fake = Arc::new(Fake::default());
        let slow = Timing {
            notice: Duration::from_secs(60),
            ready: Duration::from_secs(60),
            ..timing()
        };
        let engine = engine_with(&fake, slow);
        kill_switch(&engine, true);
        choose(&engine, Apps::Except, &[STEAM]);
        connect(&engine, "best");
        on(&engine);
        std::thread::sleep(timing().suspect);
        fake.state().stale = true;
        fake.state().spare_asked = true;
        wait_fake(&fake, |s| s.spare_open);
        fake.state().plan = [Run::Silent].into();
        fake.crash();
        wait_fake(&fake, |s| !s.spare_open);
        wait_fake(&fake, |s| s.spare_open);
        assert_eq!(fake.spawns(), 2);
        engine.shutdown();
    }

    #[test]
    fn slow_dns_means_nothing_without_a_choice() {
        let fake = Arc::new(Fake::default());
        let engine = engine(&fake);
        connect(&engine, "best");
        let revision = on(&engine).revision;
        fake.state().stale = true;
        fake.state().spare_asked = true;
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(engine.status().revision, revision);
        engine.shutdown();
    }

    /// Упало ядро, а сервер не отвечает. Новое ядро не останавливаем, и к его адаптеру пускаем
    /// ещё до того, как VPN ответил.
    #[test]
    fn programs_without_the_vpn_do_not_wait_for_the_server() {
        let (fake, engine) = with_steam(true);
        let blocks = fake.blocks.load(Ordering::SeqCst);
        fake.state().plan = [Run::Silent].into();
        fake.crash();
        wait(&engine, |s| s.blocked && s.split.is_some());
        wait_fake(&fake, |s| s.spare_open);
        assert!(fake.blocks.load(Ordering::SeqCst) > blocks);
        long();
        assert_eq!(fake.spawns(), 2);
        // Сменилась сеть: в новой ядро запускаем заново.
        fake.state().plan = [Run::Silent].into();
        fake.network(|_| {});
        let deadline = Instant::now() + Duration::from_secs(5);
        while fake.spawns() < 3 {
            assert!(Instant::now() < deadline, "ядро не перезапустилось");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Человек поменял выбор, не дождавшись VPN.
        choose(&engine, Apps::Only, &[STEAM]);
        let status = on(&engine);
        assert_eq!(status.split, split_of(Apps::Only, 1));
        assert!(!status.blocked);
        assert!(!fake.state().spare_open);
        assert_eq!(fake.max_alive.load(Ordering::SeqCst), 1);
        engine.shutdown();
    }

    /// Выбрали локацию, которая не отвечает, при закрытом интернете.
    #[test]
    fn dead_location_does_not_cut_programs_without_the_vpn() {
        let (fake, engine) = with_steam(true);
        fake.state().plan = [Run::Silent].into();
        connect(&engine, "s1");
        wait(&engine, |s| {
            s.server.as_deref() == Some("s1") && s.blocked && s.split.is_some()
        });
        long();
        assert_eq!(engine.status().state, TunnelState::Connecting);
        assert_eq!(fake.spawns(), 2);
        engine.shutdown();
        assert!(!fake.blocked_now());
        assert!(!fake.state().spare_open);
    }

    /// Без Kill Switch всё как раньше: не вышло — VPN выключается, интернет открыт у всех.
    #[test]
    fn without_the_kill_switch_a_dead_server_ends_the_session() {
        let fake = Arc::new(Fake::default());
        fake.state().plan = [Run::Silent].into();
        let engine = engine(&fake);
        choose(&engine, Apps::Except, &[STEAM]);
        connect(&engine, "best");
        off_with(&engine, TunnelError::ServerDown);
        assert_eq!(engine.status().split, None);
        assert_eq!(fake.alive.load(Ordering::SeqCst), 0);
        assert!(!fake.state().spare_open);
    }

    #[test]
    fn updated_store_program_is_found_again() {
        const FOLDER: &str = r"C:\Program Files\WindowsApps\Bank_1.0.0.0_x64__8wekyb3d8bbwe";
        let fake = Arc::new(Fake::default());
        fake.state().packages = vec![package(FOLDER)];
        let engine = engine(&fake);
        kill_switch(&engine, true);
        choose(&engine, Apps::Except, &[BANK]);
        connect(&engine, "best");
        on(&engine);
        let new = FOLDER.replace("1.0.0.0", "1.1.0.0");
        fake.state().packages = vec![package(FOLDER), package(&new)];
        wait_fake(&fake, |s| s.config.contains("Bank_1.1.0.0"));
        on(&engine);
        assert_eq!(fake.spawns(), 2);
        // Старую папку удалили: прерывать связь незачем.
        fake.state().packages = vec![package(&new)];
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(fake.spawns(), 2);
        engine.shutdown();
    }

    /// Новое ядро без Kill Switch на пару секунд открывает всех: сами этого не делаем.
    #[test]
    fn store_update_without_the_kill_switch_waits_for_the_human() {
        const FOLDER: &str = r"C:\Program Files\WindowsApps\Bank_1.0.0.0_x64__8wekyb3d8bbwe";
        for mode in [Apps::Except, Apps::Only] {
            let fake = Arc::new(Fake::default());
            fake.state().packages = vec![package(FOLDER)];
            let engine = engine(&fake);
            choose(&engine, mode, &[BANK]);
            connect(&engine, "best");
            on(&engine);
            fake.state().packages = vec![package(&FOLDER.replace("1.0.0.0", "1.1.0.0"))];
            std::thread::sleep(Duration::from_millis(80));
            assert_eq!(fake.spawns(), 1);
            // Зашли на экран «Приложения» и вышли: выбор тот же.
            choose(&engine, mode, &[BANK]);
            if mode == Apps::Except {
                wait_fake(&fake, |s| s.config.contains("Bank_1.1.0.0"));
                on(&engine);
            } else {
                std::thread::sleep(Duration::from_millis(80));
                assert_eq!(fake.spawns(), 1, "новая папка и так идёт через VPN");
            }
            engine.shutdown();
        }
    }
}
