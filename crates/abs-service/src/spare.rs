//! DNS, когда человек выбрал программы (`docs/core.md`, «Приложения»).
//!
//! Адреса сайтов спрашивает раздел `dns` из подписки, обычно через VPN. Если VPN-сервер пропал,
//! программы, которые идут мимо VPN, остались бы без адресов. Поэтому все запросы Windows ядро
//! передаёт сюда.
//!
//! Пока VPN работает, дверь закрыта: запрос возвращается ядру, в раздел `dns` из подписки, а ответ
//! отдаётся как есть. Нет ответа две секунды — служба узнаёт, что с DNS непорядок. Открывает дверь
//! только логика подключения, когда VPN не отвечает: тогда запрос уходит мимо VPN, но шифрованным
//! (DNS over HTTPS). Имена сайтов нигде не записываются.

use std::io::{ErrorKind, Read, Result, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use abs_core::Secret;
use abs_core::dns;
use abs_core::split::{SPARE_DNS, SPARE_USER, Spare};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};

/// Кого спрашиваем: крупные открытые серверы, у которых сертификат выписан прямо на адрес.
const SERVERS: [Ipv4Addr; 2] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8)];
/// Столько ждём первый сервер, прежде чем спросить и второй.
const HEAD_START: Duration = Duration::from_millis(700);
/// Дольше этого ответа не ждём: Windows к тому времени спросит ещё раз сама.
const ANSWER_TIME: Duration = Duration::from_secs(4);
/// Столько ждём первый запрос.
const IDLE: Duration = Duration::from_secs(5);
/// На весь вход: ядро на этом же компьютере присылает его сразу, а чужие места не займут.
const ENTER: Duration = Duration::from_secs(2);
/// Следующего запроса по тому же соединению ждём столько. Windows на каждый вопрос заводит новое,
/// и пустые держать незачем: они занимали бы места.
const NEXT: Duration = Duration::from_millis(500);
/// Столько соединений и столько запросов сразу; остальные остаются без ответа. Когда VPN пропал,
/// все программы переспрашивают адреса разом.
const MAX_CLIENTS: usize = 512;
/// Раздел `dns` из подписки молчит столько — пора проверить VPN.
const SUSPECT: Duration = Duration::from_secs(2);
/// Дольше не ждём: Windows к тому времени уже сдалась.
const BACK_TIME: Duration = Duration::from_secs(11);
/// Через столько спрашиваем его ещё раз.
const BACK_AGAIN: Duration = Duration::from_secs(3);
/// Так часто смотрим, не открыли ли дверь, пока ждём.
const BACK_STEP: Duration = Duration::from_millis(200);
/// Самый длинный запрос и ответ.
const MAX_MESSAGE: usize = 4096;
/// Заголовки ответа длиннее не читаем.
const MAX_HEAD: usize = 16 * 1024;

/// Соединение с сервером DNS мимо туннеля.
pub type Dial = Box<dyn Fn(Ipv4Addr, Duration) -> Result<TcpStream> + Send + Sync>;

/// Дорога к разделу `dns` из подписки: готовый сокет, привязанный к нашему адаптеру.
pub type Back = Box<dyn Fn() -> Result<UdpSocket> + Send + Sync>;

/// Кто отвечает на запрос. Отдельно от двери, чтобы проверять её без сети.
type Resolver = Box<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

struct Shared {
    password: Secret<String>,
    open: AtomicBool,
    /// Живая проверка: молчим, как если бы мешала другая программа.
    muted: AtomicBool,
    asked: AtomicBool,
    clients: AtomicUsize,
    questions: AtomicUsize,
    back: Back,
    resolver: Resolver,
    tally: Tally,
}

/// Счёт запросов, пока дверь открыта. Только числа: имена сайтов не записываем.
#[derive(Default)]
struct Tally {
    answered: AtomicUsize,
    silent: AtomicUsize,
    crowded: AtomicUsize,
}

/// Дверь DNS: порт на `127.0.0.1` с паролем. Живёт, пока работает служба.
pub struct Door {
    port: u16,
    shared: Arc<Shared>,
}

impl Door {
    pub fn new(
        back: Back,
        dial: Dial,
        tls: Arc<ClientConfig>,
    ) -> std::result::Result<Self, String> {
        let upstream = Arc::new(Upstream {
            dial,
            tls,
            best: AtomicUsize::new(0),
        });
        Self::with(back, Box::new(move |query| ask(&upstream, query)))
    }

    fn with(back: Back, resolver: Resolver) -> std::result::Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("запасной DNS: порт ({})", e.kind()))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("запасной DNS: порт ({})", e.kind()))?
            .port();
        let shared = Arc::new(Shared {
            password: crate::probing::password()?,
            open: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            asked: AtomicBool::new(false),
            clients: AtomicUsize::new(0),
            questions: AtomicUsize::new(0),
            back,
            resolver,
            tally: Tally::default(),
        });
        let door = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("spare-dns".into())
            .spawn(move || accept(&listener, &door))
            .map_err(|e| format!("запасной DNS: поток ({})", e.kind()))?;
        Ok(Self { port, shared })
    }

    /// Куда ядру передавать запросы.
    pub fn spare(&self) -> Spare {
        Spare {
            port: self.port,
            password: self.shared.password.clone(),
        }
    }

    /// `true` — дверь была в другом положении.
    pub fn set_open(&self, open: bool) -> bool {
        self.shared.open.swap(open, Ordering::SeqCst) != open
    }

    /// Только для живой проверки в тестовой сборке: дверь не отвечает совсем.
    pub fn mute(&self, on: bool) {
        self.shared.muted.store(on, Ordering::SeqCst);
    }

    /// Сколько запросов получили ответ, остались без него и не поместились с прошлого вопроса.
    pub fn tally(&self) -> [usize; 3] {
        let tally = &self.shared.tally;
        [&tally.answered, &tally.silent, &tally.crowded].map(|n| n.swap(0, Ordering::SeqCst))
    }

    /// Молчал ли раздел `dns` из подписки с прошлого вопроса.
    pub fn asked(&self) -> bool {
        self.shared.asked.swap(false, Ordering::SeqCst)
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        if shared.clients.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            shared.clients.fetch_sub(1, Ordering::SeqCst);
            shared.tally.crowded.fetch_add(1, Ordering::SeqCst);
            continue;
        }
        let client = Arc::clone(shared);
        let spawned = std::thread::Builder::new()
            .name("spare-dns-client".into())
            .spawn(move || {
                let _ = serve(stream, &client);
                client.clients.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            shared.clients.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn refused() -> std::io::Error {
    ErrorKind::PermissionDenied.into()
}

fn read<const N: usize>(stream: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_vec(stream: &mut impl Read, len: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0u8; len];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Сравнение, которое не выдаёт временем, сколько знаков совпало.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

/// Соединение, которое читают не дольше срока, сколько бы раз ни читали.
struct Timed<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for Timed<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buffer)
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, buffer: &[u8]) -> Result<usize> {
        self.stream.write(buffer)
    }
    fn flush(&mut self) -> Result<()> {
        self.stream.flush()
    }
}

/// Вход SOCKS5: пароль и одно-единственное место назначения.
fn enter(stream: &mut (impl Read + Write), password: &str) -> Result<()> {
    let [version, methods] = read(stream)?;
    let methods = read_vec(stream, methods.into())?;
    if version != 5 || !methods.contains(&2) {
        stream.write_all(&[5, 0xff])?;
        return Err(refused());
    }
    stream.write_all(&[5, 2])?;
    let [_, len] = read(stream)?;
    let user = read_vec(stream, len.into())?;
    let [len] = read(stream)?;
    let pass = read_vec(stream, len.into())?;
    if !(same(&user, SPARE_USER.as_bytes()) & same(&pass, password.as_bytes())) {
        stream.write_all(&[1, 1])?;
        return Err(refused());
    }
    stream.write_all(&[1, 0])?;
    let [version, command, _, kind] = read(stream)?;
    // Соединение с адресом IPv4: никуда, кроме запасного DNS, эта дверь не ведёт.
    let ours = (version, command, kind) == (5, 1, 1) && {
        let [a, b, c, d, high, low] = read(stream)?;
        let target = SocketAddrV4::new([a, b, c, d].into(), u16::from_be_bytes([high, low]));
        SPARE_DNS
            .parse()
            .is_ok_and(|ip| target == SocketAddrV4::new(ip, 53))
    };
    stream.write_all(&[5, if ours { 0 } else { 2 }, 0, 1, 0, 0, 0, 0, 0, 0])?;
    if ours { Ok(()) } else { Err(refused()) }
}

/// Вопросы одного соединения, на которые ещё нет ответа, и когда оно последний раз было занято.
struct Pending {
    questions: Vec<Vec<u8>>,
    busy: Instant,
}

/// Запросы идут как в DNS по TCP: длина и сам запрос. С одного порта программа может спросить
/// сразу о нескольких сайтах, поэтому ответы не ждут друг друга.
fn serve(mut stream: TcpStream, shared: &Arc<Shared>) -> Result<()> {
    stream.set_write_timeout(Some(IDLE))?;
    let _ = stream.set_nodelay(true);
    let deadline = Instant::now() + ENTER;
    let mut guest = Timed {
        stream: &mut stream,
        deadline,
    };
    enter(&mut guest, shared.password.expose())?;
    let result = questions(&mut stream, shared);
    let _ = stream.shutdown(std::net::Shutdown::Both);
    result
}

fn questions(stream: &mut TcpStream, shared: &Arc<Shared>) -> Result<()> {
    let writer = Arc::new(Mutex::new(stream.try_clone()?));
    let pending = Arc::new(Mutex::new(Pending {
        questions: Vec::new(),
        busy: Instant::now(),
    }));
    let lock = |pending: &Mutex<Pending>, change: &mut dyn FnMut(&mut Pending) -> bool| {
        change(&mut pending.lock().unwrap_or_else(PoisonError::into_inner))
    };
    let mut patience = IDLE;
    loop {
        stream.set_read_timeout(Some(NEXT))?;
        match stream.peek(&mut [0u8; 1]) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                let done =
                    &mut |p: &mut Pending| p.questions.is_empty() && p.busy.elapsed() >= patience;
                if lock(&pending, done) {
                    return Ok(());
                }
                continue;
            }
            Err(e) => return Err(e),
        }
        stream.set_read_timeout(Some(IDLE))?;
        let len = usize::from(u16::from_be_bytes(read(stream)?));
        // Короче своего заголовка запрос DNS не бывает.
        if !(12..=MAX_MESSAGE).contains(&len) {
            return Err(refused());
        }
        let query = read_vec(stream, len)?;
        patience = NEXT;
        // Windows повторяет вопрос, пока ждёт: на него уже ищем ответ.
        let new = &mut |p: &mut Pending| {
            let new = !p.questions.contains(&query);
            if new {
                p.questions.push(query.clone());
            }
            new
        };
        if !lock(&pending, new) {
            continue;
        }
        let (all, writer, pending) = (
            Arc::clone(shared),
            Arc::clone(&writer),
            Arc::clone(&pending),
        );
        let finish = move |all: &Shared, query: &[u8]| {
            all.questions.fetch_sub(1, Ordering::SeqCst);
            let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
            pending.questions.retain(|one| one != query);
            pending.busy = Instant::now();
        };
        if shared.questions.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            shared.tally.crowded.fetch_add(1, Ordering::SeqCst);
            finish(shared, &query);
            continue;
        }
        let spawned = std::thread::Builder::new()
            .name("spare-dns-question".into())
            .spawn(move || {
                if let Some(answer) = answer(&all, &query) {
                    let _ = reply(&writer, &answer);
                }
                finish(&all, &query);
            });
        if let Err(e) = spawned {
            shared.questions.fetch_sub(1, Ordering::SeqCst);
            return Err(e);
        }
    }
}

fn reply(writer: &Mutex<TcpStream>, answer: &[u8]) -> Result<()> {
    let len = u16::try_from(answer.len()).map_err(|_| refused())?;
    let mut packet = len.to_be_bytes().to_vec();
    packet.extend_from_slice(answer);
    writer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .write_all(&packet)
}

/// Дверь закрыта — отвечает раздел `dns` из подписки, открыта — настоящие серверы мимо VPN.
fn answer(shared: &Shared, query: &[u8]) -> Option<Vec<u8>> {
    if shared.muted.load(Ordering::SeqCst) {
        return None;
    }
    if let Some(answer) = panel(shared, query) {
        return Some(answer);
    }
    if !shared.open.load(Ordering::SeqCst) {
        return None;
    }
    // IPv6 мимо туннеля не ходит: незачем и спрашивать.
    let answer = if dns::kind(query) == Some(dns::AAAA) {
        dns::empty(query)
    } else {
        (shared.resolver)(query)
    };
    let count = match answer {
        Some(_) => &shared.tally.answered,
        None => &shared.tally.silent,
    };
    count.fetch_add(1, Ordering::SeqCst);
    answer
}

/// Спрашивает раздел `dns` из подписки. Открыли дверь, пока ждали, — дальше не ждём.
fn panel(shared: &Shared, query: &[u8]) -> Option<Vec<u8>> {
    let begun = Instant::now();
    let mut socket: Option<UdpSocket> = None;
    let mut sent: Option<Instant> = None;
    let mut buffer = [0u8; MAX_MESSAGE];
    while !shared.open.load(Ordering::SeqCst) && begun.elapsed() < BACK_TIME {
        if begun.elapsed() >= SUSPECT {
            shared.asked.store(true, Ordering::SeqCst);
        }
        let Some(way) = &socket else {
            // Не вышло — адаптера ещё нет или ядро перезапускается: попробуем снова.
            socket = (shared.back)()
                .and_then(|way| way.set_read_timeout(Some(BACK_STEP)).map(|()| way))
                .ok();
            sent = None;
            if socket.is_none() {
                std::thread::sleep(BACK_STEP);
            }
            continue;
        };
        if sent.is_none_or(|at| at.elapsed() >= BACK_AGAIN) {
            sent = Some(Instant::now());
            if way.send(query).is_err() {
                socket = None;
                std::thread::sleep(BACK_STEP);
                continue;
            }
        }
        match way.recv(&mut buffer) {
            Ok(len) if len >= 12 && buffer[..2] == query[..2] => {
                return Some(buffer[..len].to_vec());
            }
            Err(e) if !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                socket = None;
                std::thread::sleep(BACK_STEP);
            }
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------- DNS over HTTPS

/// Настоящие серверы DNS.
struct Upstream {
    dial: Dial,
    tls: Arc<ClientConfig>,
    /// Какой сервер ответил последним: с него начинаем.
    best: AtomicUsize,
}

/// Ответ первого откликнувшегося сервера.
fn ask(upstream: &Arc<Upstream>, query: &[u8]) -> Option<Vec<u8>> {
    let deadline = Instant::now() + ANSWER_TIME;
    let (sender, answers) = mpsc::channel();
    let best = upstream.best.load(Ordering::SeqCst);
    let mut failed = 0;
    for step in 0..SERVERS.len() {
        let index = (best + step) % SERVERS.len();
        let (upstream_, query, sender) = (Arc::clone(upstream), query.to_vec(), sender.clone());
        let _ = std::thread::Builder::new()
            .name("spare-dns-query".into())
            .spawn(move || {
                let answer = exchange(&upstream_, SERVERS[index], &query, deadline).ok();
                let _ = sender.send(answer.map(|answer| (index, answer)));
            });
        let more = step + 1 < SERVERS.len();
        while failed <= step {
            let left = deadline.saturating_duration_since(Instant::now());
            match answers.recv_timeout(if more { left.min(HEAD_START) } else { left }) {
                Ok(Some((index, answer))) => {
                    upstream.best.store(index, Ordering::SeqCst);
                    return Some(answer);
                }
                Ok(None) => {
                    failed += 1;
                    // Не ответил — сразу спрашиваем следующий.
                    if more {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }
    None
}

fn exchange(
    upstream: &Upstream,
    server: Ipv4Addr,
    query: &[u8],
    deadline: Instant,
) -> Result<Vec<u8>> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(ErrorKind::TimedOut.into());
    }
    let stream = (upstream.dial)(server, left)?;
    stream.set_read_timeout(Some(left))?;
    stream.set_write_timeout(Some(left))?;
    let name = ServerName::from(IpAddr::V4(server));
    let connection = ClientConnection::new(Arc::clone(&upstream.tls), name)
        .map_err(|_| std::io::Error::from(ErrorKind::InvalidInput))?;
    post(StreamOwned::new(connection, stream), server, query)
}

/// Один запрос DNS over HTTPS (RFC 8484) по HTTP/1.1.
fn post(mut stream: impl Read + Write, server: Ipv4Addr, query: &[u8]) -> Result<Vec<u8>> {
    let odd = || std::io::Error::from(ErrorKind::InvalidData);
    let mut request = format!(
        "POST /dns-query HTTP/1.1\r\nHost: {server}\r\nContent-Type: application/dns-message\r\n\
         Accept: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        query.len()
    )
    .into_bytes();
    request.extend_from_slice(query);
    stream.write_all(&request)?;
    stream.flush()?;

    let mut data = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let end = loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break end + 4;
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 || data.len() > MAX_HEAD {
            return Err(odd());
        }
        data.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
    if !head.starts_with("http/1.") || head.get(9..12) != Some("200") {
        return Err(odd());
    }
    let len: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|len| len.trim().parse().ok())
        .filter(|len| (12..=MAX_MESSAGE).contains(len))
        .ok_or_else(odd)?;
    let mut answer = data.split_off(end);
    while answer.len() < len {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(odd());
        }
        answer.extend_from_slice(&chunk[..read]);
    }
    answer.truncate(len);
    // Ответ именно на этот вопрос.
    if answer.get(..2) != query.get(..2) {
        return Err(odd());
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Соединение в памяти: что прочитать и что записано.
    struct Fake {
        input: std::io::Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Fake {
        fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
            // Сеть отдаёт ответ кусками.
            let len = buffer.len().min(7);
            self.input.read(&mut buffer[..len])
        }
    }

    impl Write for Fake {
        fn write(&mut self, buffer: &[u8]) -> Result<usize> {
            self.output.extend_from_slice(buffer);
            Ok(buffer.len())
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn query() -> Vec<u8> {
        dns::query(0x1234, "example.com").unwrap_or_default()
    }

    fn posted(answer: &[u8]) -> Option<Vec<u8>> {
        let mut fake = Fake {
            input: std::io::Cursor::new(answer.to_vec()),
            output: Vec::new(),
        };
        let result = post(&mut fake, SERVERS[0], &query()).ok();
        assert!(fake.output.ends_with(&query()), "запрос ушёл целиком");
        result
    }

    #[test]
    fn answers_are_read_carefully() {
        let body = query();
        let reply = |head: &str, body: &[u8]| [head.as_bytes(), b"\r\n\r\n", body].concat();
        let len = body.len();
        let good = format!("HTTP/1.1 200 OK\r\nContent-Length: {len}");
        assert_eq!(posted(&reply(&good, &body)), Some(body.clone()));
        // Лишнее после ответа не нужно.
        assert_eq!(
            posted(&reply(&good, &[&body[..], b"tail"].concat())),
            Some(body.clone())
        );
        let mut other = body.clone();
        other[0] ^= 1;
        for bad in [
            reply(&good, &body[1..]),
            reply(&good, &other),
            reply("HTTP/1.1 200 OK", &body),
            reply("HTTP/1.1 200 OK\r\nContent-Length: 999999", &body),
            reply(&good.replace("200", "302"), &body),
            b"HTTP/1.1 200 OK".to_vec(),
            Vec::new(),
        ] {
            assert_eq!(posted(&bad), None);
        }
    }

    /// Настоящие серверы мимо VPN: ответ помечен.
    const OUTSIDE: u8 = 0x81;
    /// Раздел `dns` из подписки.
    const PANEL: u8 = 0x80;

    fn door_to(back: Back) -> Door {
        let door = Door::with(
            back,
            Box::new(|query| {
                let mut answer = query.to_vec();
                answer[2] = OUTSIDE;
                Some(answer)
            }),
        );
        match door {
            Ok(door) => door,
            Err(e) => panic!("{e}"),
        }
    }

    /// Раздел `dns` из подписки, который отвечает, пока `works`.
    fn panel_dns(works: &Arc<AtomicBool>) -> Back {
        let Ok(server) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) else {
            panic!("сокет")
        };
        let Ok(address) = server.local_addr() else {
            panic!("адрес")
        };
        let works = Arc::clone(works);
        std::thread::spawn(move || {
            let mut buffer = [0u8; 512];
            while let Ok((len, from)) = server.recv_from(&mut buffer) {
                buffer[2] = PANEL;
                if works.load(Ordering::SeqCst) {
                    let _ = server.send_to(&buffer[..len], from);
                }
            }
        });
        way_to(address)
    }

    fn way_to(address: std::net::SocketAddr) -> Back {
        Box::new(move || {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            socket.connect(address)?;
            Ok(socket)
        })
    }

    /// VPN не отвечает.
    fn door() -> Door {
        door_to(panel_dns(&Arc::new(AtomicBool::new(false))))
    }

    /// Стучится в дверь так, как это делает ядро. Ответ — на запрос DNS.
    fn knock(door: &Door, password: &str, to: ([u8; 4], u16)) -> Option<Vec<u8>> {
        let mut stream = link(door, password, to)?;
        send(&mut stream, &query());
        receive(&mut stream)
    }

    fn send(stream: &mut TcpStream, query: &[u8]) {
        let len = u16::try_from(query.len()).unwrap_or(0);
        let _ = stream.write_all(&[&len.to_be_bytes()[..], query].concat());
    }

    fn receive(stream: &mut TcpStream) -> Option<Vec<u8>> {
        let len = u16::from_be_bytes(read(stream).ok()?);
        read_vec(stream, len.into()).ok()
    }

    fn link(door: &Door, password: &str, to: ([u8; 4], u16)) -> Option<TcpStream> {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, door.port)).ok()?;
        stream.set_read_timeout(Some(BACK_TIME * 2)).ok()?;
        stream.write_all(&[5, 2, 0, 2]).ok()?;
        assert_eq!(read(&mut stream).ok(), Some([5, 2]));
        let mut auth = vec![1, 3];
        auth.extend_from_slice(b"abs");
        auth.push(u8::try_from(password.len()).ok()?);
        auth.extend_from_slice(password.as_bytes());
        stream.write_all(&auth).ok()?;
        if read(&mut stream).ok() != Some([1, 0]) {
            return None;
        }
        let mut connect = vec![5, 1, 0, 1];
        connect.extend_from_slice(&to.0);
        connect.extend_from_slice(&to.1.to_be_bytes());
        stream.write_all(&connect).ok()?;
        if read::<10>(&mut stream).ok()?[1] != 0 {
            return None;
        }
        Some(stream)
    }

    const HERE: ([u8; 4], u16) = ([172, 19, 0, 2], 53);

    /// VPN работает — отвечает раздел `dns` из подписки, и только он. Пропал — служба узнаёт об этом
    /// за секунды, а вопрос, который уже ждёт, получает ответ, как только дверь открыли.
    #[test]
    fn the_door_decides_who_answers() {
        let works = Arc::new(AtomicBool::new(true));
        let door = door_to(panel_dns(&works));
        let password = door.spare().password.expose().clone();
        let who = |answer: Option<Vec<u8>>| answer.map(|a| a[2]);
        assert_eq!(who(knock(&door, &password, HERE)), Some(PANEL));
        assert!(!door.asked());
        assert_eq!(door.tally(), [0, 0, 0], "наружу не спрашивали");

        // Живая проверка: дверь молчит, даже когда VPN работает.
        door.mute(true);
        assert!(knock(&door, &password, HERE).is_none());
        door.mute(false);
        assert_eq!(who(knock(&door, &password, HERE)), Some(PANEL));

        works.store(false, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| who(knock(&door, &password, HERE)));
            let begun = Instant::now();
            while !door.asked() {
                assert!(begun.elapsed() < SUSPECT * 3, "служба не узнала");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(begun.elapsed() >= SUSPECT / 2);
            assert!(
                !waiting.is_finished(),
                "закрытая дверь наружу не спрашивает"
            );
            assert!(door.set_open(true));
            assert!(!door.set_open(true));
            assert_eq!(waiting.join().ok().flatten(), Some(OUTSIDE));
        });
        assert_eq!(who(knock(&door, &password, HERE)), Some(OUTSIDE));
        assert_eq!(door.tally(), [2, 0, 0]);

        works.store(true, Ordering::SeqCst);
        door.set_open(false);
        assert_eq!(who(knock(&door, &password, HERE)), Some(PANEL));
    }

    /// С одного порта спросили о двух сайтах: молчание по первому не держит второй. Повтор вопроса,
    /// на который ответа ещё нет, дальше не уходит.
    #[test]
    fn questions_on_one_link_do_not_wait_for_each_other() {
        let Ok(server) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) else {
            panic!("сокет")
        };
        let Ok(address) = server.local_addr() else {
            panic!("адрес")
        };
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            let mut buffer = [0u8; 512];
            while let Ok((len, from)) = server.recv_from(&mut buffer) {
                if let Ok(mut log) = log.lock() {
                    log.push(buffer[1]);
                }
                if buffer[1] != 1 {
                    let _ = server.send_to(&buffer[..len], from);
                }
            }
        });
        let door = door_to(way_to(address));
        let password = door.spare().password.expose().clone();
        let Some(mut stream) = link(&door, &password, HERE) else {
            panic!("вход")
        };
        let ask = |id| dns::query(id, "example.com").unwrap_or_default();
        let begun = Instant::now();
        for id in [1, 1, 2, 1, 3] {
            send(&mut stream, &ask(id));
        }
        let mut ids = [receive(&mut stream), receive(&mut stream)].map(|a| a.map(|a| a[1]));
        ids.sort_unstable();
        assert_eq!(ids, [Some(2), Some(3)]);
        assert!(begun.elapsed() < Duration::from_secs(1));
        // У каждого вопроса свой поток: первый мог дойти позже, чем ответили на остальные.
        // Лишним повторам, если они есть, даём время появиться.
        std::thread::sleep(Duration::from_millis(300));
        let count = asked
            .lock()
            .map(|l| l.iter().filter(|id| **id == 1).count());
        assert_eq!(count.ok(), Some(1));
        // Дверь открыли — ответ на первый приходит по тому же соединению.
        door.set_open(true);
        assert_eq!(
            receive(&mut stream).map(|a| (a[1], a[2])),
            Some((1, OUTSIDE))
        );
        // Вопросов больше нет: место освобождается само.
        assert_eq!(receive(&mut stream), None);
    }

    /// Чужая программа без пароля присылает по байту, чтобы занять место.
    #[test]
    fn a_slow_guest_is_shown_out() {
        let door = door();
        let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, door.port)) else {
            panic!("connect")
        };
        let begun = Instant::now();
        let _ = stream.write_all(&[5, 200]);
        while stream.write_all(&[0]).is_ok() {
            assert!(begun.elapsed() < ENTER * 2, "место всё ещё занято");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Ядро перезапускается: дороги пока нет, а потом она появилась.
    #[test]
    fn a_question_waits_for_the_adapter() {
        let works = Arc::new(AtomicBool::new(true));
        let (way, tries) = (panel_dns(&works), AtomicUsize::new(0));
        let door = door_to(Box::new(move || {
            if tries.fetch_add(1, Ordering::SeqCst) < 3 {
                return Err(ErrorKind::NotFound.into());
            }
            way()
        }));
        let password = door.spare().password.expose().clone();
        let answer = knock(&door, &password, HERE);
        assert_eq!(answer.map(|a| a[2]), Some(PANEL));
    }

    /// VPN пропал, и все программы переспрашивают адреса разом: место после ответа освобождается.
    #[test]
    fn a_crowd_of_questions_is_answered() {
        let door = door();
        door.set_open(true);
        let password = door.spare().password.expose().clone();
        for _ in 0..2 {
            let answers: Vec<_> = std::thread::scope(|scope| {
                let all: Vec<_> = (0..200)
                    .map(|_| scope.spawn(|| knock(&door, &password, HERE)))
                    .collect();
                all.into_iter()
                    .map(|one| one.join().ok().flatten())
                    .collect()
            });
            assert!(answers.iter().all(Option::is_some));
        }
        assert_eq!(door.tally(), [400, 0, 0]);
        assert_eq!(door.tally(), [0, 0, 0]);
    }

    #[test]
    fn the_door_leads_nowhere_else_and_needs_the_password() {
        let door = door();
        door.set_open(true);
        let password = door.spare().password.expose().clone();
        assert!(password.len() >= 32);
        assert_eq!(knock(&door, "wrong", HERE), None);
        assert_eq!(knock(&door, "", HERE), None);
        for to in [
            ([1, 1, 1, 1], 53),
            ([172, 19, 0, 2], 443),
            ([127, 0, 0, 1], 53),
        ] {
            assert_eq!(knock(&door, &password, to), None, "{to:?}");
        }
        // Без пароля дверь не открывается совсем.
        let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, door.port)) else {
            panic!("connect")
        };
        assert!(stream.write_all(&[5, 1, 0]).is_ok());
        assert_eq!(read(&mut stream).ok(), Some([5, 0xff]));
    }

    /// Настоящее ядро с выбранной программой. Вместо туннеля — вход, который отправляет всё
    /// на `address`: так Windows спрашивает свой DNS, а служба — раздел `dns` из подписки.
    fn core(door: &Door, address: &str, dns: &serde_json::Value) -> (crate::core::Xray, u16) {
        use abs_core::apps::{Choice, Mode};
        use abs_core::geo::GeoBases;
        use abs_core::prepare::{Platform, TUN_TAG, prepare_with_inbound};
        use abs_core::split::{Here, apply};
        use serde_json::json;

        let Ok(entry) = crate::probing::free_port() else {
            panic!("порт")
        };
        let prepared = prepare_with_inbound(
            &json!({ "outbounds": [{ "protocol": "freedom" }], "dns": { "servers": [dns] } }),
            json!({ "tag": TUN_TAG, "listen": "127.0.0.1", "port": entry, "protocol": "dokodemo-door",
                "settings": { "address": address, "port": 53, "network": "udp" } }),
            &GeoBases::default(),
            &std::collections::BTreeMap::new(),
        );
        let Ok(prepared) = prepared else {
            panic!("prepare")
        };
        let mut config = prepared.config.expose().clone();
        let choice = Choice {
            mode: Mode::Except,
            apps: [r"D:\Steam\".to_string()].into(),
            ..Choice::default()
        };
        let here = Here {
            home: r"C:\Program Files\ABS VPN\",
            packages: &[],
            spare: Some(&door.spare()),
            ..Here::bare(Platform::Windows)
        };
        assert!(apply(&mut config, &choice, &here).is_ok_and(|done| done.apps.is_some()));
        let paths = crate::core::Paths::workspace();
        match crate::core::spawn(&paths, &Secret::new(config.to_string())) {
            Ok(core) => (core, entry),
            Err(e) => panic!("ядро: {e}"),
        }
    }

    /// Вся дорога на настоящем ядре: Windows → ядро → служба → снова ядро → раздел `dns`
    /// из подписки. Раздел замолчал — на тот же вопрос с того же порта отвечает дверь.
    #[test]
    fn the_core_brings_queries_to_the_door() {
        use abs_core::prepare::WINDOWS_TUN_DNS;
        use serde_json::json;

        crate::log::init(std::env::temp_dir().join("abs-spare-test"), false);
        // Сервер из подписки: отвечает адресом 192.0.2.7, пока `works`.
        let works = Arc::new(AtomicBool::new(true));
        let Ok(server) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) else {
            panic!("сокет")
        };
        let port = server.local_addr().map_or(0, |a| a.port());
        let answers = Arc::clone(&works);
        std::thread::spawn(move || {
            let mut buffer = [0u8; 512];
            while let Ok((len, from)) = server.recv_from(&mut buffer) {
                if !answers.load(Ordering::SeqCst) {
                    continue;
                }
                let end = 12 + buffer[12..len].iter().position(|b| *b == 0).unwrap_or(0) + 5;
                let mut answer = buffer[..end].to_vec();
                answer[2..12].copy_from_slice(&[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
                answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4, 192, 0, 2, 7]);
                let _ = server.send_to(&answer, from);
            }
        });
        let dns = json!({ "address": "127.0.0.1", "port": port });
        // У нас один вход на ядро, поэтому ядер два: второе отвечает службе.
        let second = door();
        let (_back, back) = core(&second, SPARE_DNS, &dns);
        let door = door_to(way_to((Ipv4Addr::LOCALHOST, back).into()));
        let (_front, front) = core(&door, WINDOWS_TUN_DNS, &dns);

        let Ok(windows) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) else {
            panic!("сокет")
        };
        let ask = |name: &str, seconds: u64| {
            let query = dns::query(0x1234, name)?;
            windows
                .set_read_timeout(Some(Duration::from_secs(seconds)))
                .ok()?;
            windows.send_to(&query, (Ipv4Addr::LOCALHOST, front)).ok()?;
            let mut buffer = [0u8; 512];
            let len = windows.recv(&mut buffer).ok()?;
            Some(buffer[..len].to_vec())
        };
        // Пока ядро не запустилось, Windows сразу отвечает, что порт закрыт.
        let panel = (0..60).find_map(|_| {
            std::thread::sleep(Duration::from_millis(200));
            ask("a.example.com", 1)
        });
        let address = panel.and_then(|a| dns::answer(0x1234, &a));
        assert_eq!(address, Some(Ipv4Addr::new(192, 0, 2, 7)));
        // Ответы на повторы, пока ядра запускались.
        while windows.recv(&mut [0u8; 512]).is_ok() {}
        door.asked();
        assert_eq!(door.tally(), [0, 0, 0]);

        works.store(false, Ordering::SeqCst);
        let deadline = Instant::now() + SUSPECT * 4;
        while !door.asked() {
            assert!(Instant::now() < deadline, "служба не узнала");
            // Повторяем, как Windows: вопрос, заданный в тот миг, когда закрывается простаивающее
            // соединение, теряется.
            assert!(ask("b.example.com", 1).is_none());
        }
        door.set_open(true);
        // Первый вопрос ещё ждёт: ответ приходит без повтора.
        assert!(
            windows
                .set_read_timeout(Some(Duration::from_secs(3)))
                .is_ok()
        );
        let mut buffer = [0u8; 512];
        assert!(windows.recv(&mut buffer).is_ok());
        assert_eq!(buffer[2], OUTSIDE);
        assert_eq!(ask("c.example.com", 3).map(|a| a[2]), Some(OUTSIDE));
    }

    #[test]
    fn asks_the_next_server_when_the_first_is_silent() {
        let Ok(tls) = abs_probe::tls_config() else {
            panic!("tls")
        };
        let dialed = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&dialed);
        let upstream = Arc::new(Upstream {
            dial: Box::new(move |server, _| {
                if let Ok(mut list) = log.lock() {
                    list.push(server);
                }
                Err(ErrorKind::ConnectionRefused.into())
            }),
            tls,
            best: AtomicUsize::new(1),
        });
        let started = Instant::now();
        assert_eq!(ask(&upstream, &query()), None);
        assert!(started.elapsed() < HEAD_START, "отказ виден сразу");
        let dialed = dialed.lock().map(|l| l.clone()).unwrap_or_default();
        assert_eq!(
            dialed,
            [SERVERS[1], SERVERS[0]],
            "первым — тот, что отвечал"
        );
    }

    /// Настоящие серверы, по сети этого компьютера: `cargo test -p abs-service -- --ignored spare`.
    #[test]
    #[ignore = "нужна сеть"]
    fn real_servers_answer() {
        let Ok(tls) = abs_probe::tls_config() else {
            panic!("tls")
        };
        let upstream = Upstream {
            dial: Box::new(|server, time| {
                TcpStream::connect_timeout(&SocketAddrV4::new(server, 443).into(), time)
            }),
            tls,
            best: AtomicUsize::new(0),
        };
        for server in SERVERS {
            let deadline = Instant::now() + Duration::from_secs(10);
            let answer = exchange(&upstream, server, &query(), deadline);
            let address = answer.ok().and_then(|a| dns::answer(0x1234, &a));
            assert!(address.is_some(), "{server} не ответил");
        }
    }
}
