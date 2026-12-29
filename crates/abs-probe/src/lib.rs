//! Замер задержки (`docs/core.md`, «Задержка и доступность»).
//!
//! Ядро для проверки уже запущено (службой на Windows, процессом `:probe` на Android) и слушает
//! SOCKS5 на `127.0.0.1`. Замер — два GET на `probe.url` по одному соединению (keep-alive).
//! Первый проверяет, что сервер правда пропускает трафик; в его время входит установка
//! соединения, поэтому на экран идёт время второго. TCP-пинга нет: порт может отвечать,
//! а VPN — нет.
#![forbid(unsafe_code)]

pub mod route;

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use abs_core::diagnosis::FOREIGN;
use abs_core::probe::Row;
use abs_core::subscription::Protocol;
use abs_core::{AppConfig, Secret};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// Заголовки ответа длиннее не читаем.
const MAX_HEAD: usize = 16 * 1024;

/// Адрес проверки из `config/app.json → probe.url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub tls: bool,
}

impl Target {
    pub fn parse(link: &str) -> Option<Self> {
        let url = url::Url::parse(link).ok()?;
        let tls = match url.scheme() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        Some(Self {
            host: url.host_str()?.to_string(),
            port: url.port_or_known_default()?,
            path: url.path().to_string(),
            tls,
        })
    }
}

/// Настройки TLS: корневые сертификаты Mozilla, криптография ring — как у загрузки подписки.
// Устаревшим ring называют за отсутствие постквантовых алгоритмов; для проверки связи он годится.
#[allow(deprecated)]
pub fn tls_config() -> std::result::Result<Arc<ClientConfig>, String> {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Почему не вышло, по-русски и без адресов: для журнала. Различает то, что ведёт к разным
/// причинам: не нашёлся адрес, соединение закрыли, сбросили или оно молчит, подменён сертификат.
pub fn why(error: &Error) -> &'static str {
    if let Some(tls) = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<rustls::Error>())
    {
        return match tls {
            rustls::Error::InvalidCertificate(_) => FOREIGN,
            _ => "ошибка TLS",
        };
    }
    // Поиск имени: Windows отвечает кодами WSAHOST_NOT_FOUND … WSANO_DATA, у Android — только текст.
    if matches!(error.raw_os_error(), Some(11001..=11004))
        || error.to_string().contains("failed to lookup address")
    {
        return "адрес не найден (DNS)";
    }
    match error.kind() {
        ErrorKind::UnexpectedEof => "соединение закрыто",
        ErrorKind::ConnectionReset => "соединение сброшено",
        ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => "соединение прервано",
        ErrorKind::ConnectionRefused => "отказано в соединении",
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "нет ответа",
        ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => "нет дороги",
        ErrorKind::PermissionDenied => "запрещено системой",
        ErrorKind::AddrNotAvailable => "адаптер не готов",
        _ => "соединение оборвалось",
    }
}

/// Соединение с общим сроком на всё: каждое чтение и запись ждут не дольше, чем осталось.
struct Timed {
    stream: TcpStream,
    deadline: Instant,
}

impl Timed {
    fn left(&self) -> Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(left)
    }
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        self.stream.read(buffer)
    }
}

impl Write for Timed {
    fn write(&mut self, buffer: &[u8]) -> Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> Result<()> {
        self.stream.flush()
    }
}

fn odd(what: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, what)
}

fn short(len: usize) -> Result<u8> {
    u8::try_from(len).map_err(|_| odd("слишком длинное имя"))
}

/// Приветствие SOCKS5 и пароль.
fn sign_in(stream: &mut Timed, user: &str, password: &str) -> Result<()> {
    stream.write_all(&[5, 1, 2])?;
    let mut two = [0u8; 2];
    stream.read_exact(&mut two)?;
    if two != [5, 2] {
        return Err(odd("вход не просит пароль"));
    }
    let mut auth = vec![1, short(user.len())?];
    auth.extend_from_slice(user.as_bytes());
    auth.push(short(password.len())?);
    auth.extend_from_slice(password.as_bytes());
    stream.write_all(&auth)?;
    stream.read_exact(&mut two)?;
    if two[1] != 0 {
        return Err(odd("пароль не подошёл"));
    }
    Ok(())
}

/// Просит ядро соединить с адресом проверки. Имя узнаёт сам сервер VPN.
fn socks(stream: &mut Timed, user: &str, password: &str, target: &Target) -> Result<()> {
    sign_in(stream, user, password)?;
    let mut connect = vec![5, 1, 0, 3, short(target.host.len())?];
    connect.extend_from_slice(target.host.as_bytes());
    connect.extend_from_slice(&target.port.to_be_bytes());
    stream.write_all(&connect)?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head)?;
    if head[1] != 0 {
        return Err(odd("ядро отказало"));
    }
    let rest = match head[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len)?;
            usize::from(len[0]) + 2
        }
        _ => return Err(odd("ответ SOCKS")),
    };
    stream.read_exact(&mut vec![0u8; rest])
}

/// Один GET с keep-alive. Ответ должен быть 204: у него нет тела, соединение сразу свободно.
fn get(stream: &mut (impl Read + Write), target: &Target) -> Result<()> {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: ABS-VPN\r\nConnection: keep-alive\r\n\r\n",
        target.path, target.host
    );
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    let mut head = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        head.extend_from_slice(&chunk[..read]);
        if head.len() > MAX_HEAD {
            return Err(odd("слишком длинный ответ"));
        }
    }
    if head.starts_with(b"HTTP/1.") && head.get(8..12) == Some(b" 204") {
        Ok(())
    } else {
        Err(odd("ответ не 204"))
    }
}

fn twice(mut stream: impl Read + Write, target: &Target) -> Result<Duration> {
    get(&mut stream, target)?;
    let started = Instant::now();
    get(&mut stream, target)?;
    Ok(started.elapsed())
}

/// Что и как проверять: одинаково для всех серверов.
#[derive(Clone)]
pub struct Meter {
    target: Target,
    tls: Arc<ClientConfig>,
    timeout: Duration,
    parallel: usize,
}

/// Вход запущенного ядра.
#[derive(Debug, Clone)]
pub struct Entry {
    pub port: u16,
    pub password: Secret<String>,
}

/// Чем кончилась проверка строки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Alive {
        ms: u32,
        /// Протокол сервера, который ответил.
        protocol: Option<Protocol>,
    },
    Down,
}

impl Meter {
    pub fn new(app: &AppConfig) -> std::result::Result<Self, String> {
        Ok(Self {
            target: Target::parse(&app.probe.url).ok_or("probe.url в config/app.json не адрес")?,
            tls: tls_config()?,
            timeout: Duration::from_secs(u64::from(app.probe.timeout_sec.max(1))),
            parallel: usize::try_from(app.probe.parallel).unwrap_or(1).max(1),
        })
    }

    /// Время второго GET через сервер с именем `user`. На всё вместе — `timeout`.
    pub fn measure(&self, entry: &Entry, user: &str) -> Result<Duration> {
        let deadline = Instant::now() + self.timeout;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, entry.port));
        let stream = TcpStream::connect_timeout(&address, self.timeout)?;
        stream.set_nodelay(true)?;
        let mut stream = Timed { stream, deadline };
        socks(&mut stream, user, entry.password.expose(), &self.target)?;
        if !self.target.tls {
            return twice(stream, &self.target);
        }
        let name = ServerName::try_from(self.target.host.clone()).map_err(|_| odd("имя"))?;
        let connection =
            ClientConnection::new(Arc::clone(&self.tls), name).map_err(|_| odd("TLS"))?;
        twice(StreamOwned::new(connection, stream), &self.target)
    }

    /// Проверяет строку: все её серверы сразу, ответ — самый быстрый из первой группы,
    /// где кто-то жив. Группы ниже не ждём, если выше уже ответили все, кто мог.
    fn row(&self, entry: &Entry, row: &Row) -> Outcome {
        let (send, receive) = mpsc::channel();
        let mut waiting: Vec<usize> = row.groups.iter().map(Vec::len).collect();
        for (group, candidates) in row.groups.iter().enumerate() {
            for candidate in candidates {
                let (meter, entry, send) = (self.clone(), entry.clone(), send.clone());
                let (user, protocol) = (candidate.user.clone(), candidate.protocol);
                // Поток не переживёт срок замера, даже если ответа уже никто не ждёт.
                let spawned = std::thread::Builder::new()
                    .name("probe-server".into())
                    .spawn(move || {
                        let result = meter.measure(&entry, &user).ok();
                        let _ = send.send((group, result.map(|time| (time, protocol))));
                    });
                if spawned.is_err() {
                    waiting[group] -= 1;
                }
            }
        }
        drop(send);
        let mut best: Vec<Option<(Duration, Option<Protocol>)>> = vec![None; waiting.len()];
        loop {
            for (left, best) in waiting.iter().zip(&best) {
                if *left > 0 {
                    break;
                }
                if let Some((time, protocol)) = best {
                    return Outcome::Alive {
                        ms: u32::try_from(time.as_millis()).unwrap_or(u32::MAX).max(1),
                        protocol: *protocol,
                    };
                }
            }
            let Ok((group, result)) = receive.recv() else {
                return Outcome::Down;
            };
            waiting[group] -= 1;
            if let Some((time, protocol)) = result
                && best[group].is_none_or(|(old, _)| time < old)
            {
                best[group] = Some((time, protocol));
            }
        }
    }

    /// Отвечает ли ещё само ядро: вход открывается и принимает пароль.
    fn core_alive(&self, entry: &Entry, user: &str) -> bool {
        let time = Duration::from_secs(2);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, entry.port));
        TcpStream::connect_timeout(&address, time).is_ok_and(|stream| {
            let mut stream = Timed {
                stream,
                deadline: Instant::now() + time,
            };
            sign_in(&mut stream, user, entry.password.expose()).is_ok()
        })
    }

    /// Проверяет строки сверху вниз, не больше `parallel` одновременно; `on_result` вызывается
    /// сразу, как готова строка. `keep` — продолжать ли. `false` — ядро пропало: строки, о которых
    /// не сообщили, остались непроверенными.
    pub fn run(
        &self,
        entry: &Entry,
        rows: &[Row],
        keep: &(dyn Fn() -> bool + Sync),
        on_result: &(dyn Fn(&str, Outcome) + Sync),
    ) -> bool {
        let lost = AtomicBool::new(false);
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..self.parallel.min(rows.len()) {
                scope.spawn(|| {
                    while let Some(row) = rows.get(next.fetch_add(1, Ordering::SeqCst)) {
                        if !keep() || lost.load(Ordering::SeqCst) {
                            return;
                        }
                        let outcome = self.row(entry, row);
                        let user = row.groups.iter().flatten().next();
                        // «Не ответил» может значить, что умер не сервер, а само ядро.
                        if outcome == Outcome::Down
                            && user.is_some_and(|c| !self.core_alive(entry, &c.user))
                        {
                            lost.store(true, Ordering::SeqCst);
                            return;
                        }
                        on_result(&row.server, outcome);
                    }
                });
            }
        });
        !lost.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target() {
        assert_eq!(
            Target::parse("https://www.gstatic.com/generate_204"),
            Some(Target {
                host: "www.gstatic.com".into(),
                port: 443,
                path: "/generate_204".into(),
                tls: true
            })
        );
        assert_eq!(
            Target::parse("http://example.com").map(|t| (t.port, t.tls)),
            Some((80, false))
        );
        assert_eq!(Target::parse("ftp://example.com/x"), None);
    }

    /// Поток из готовых ответов: сколько запросов пришло и что на них ответить.
    struct Script {
        answers: std::vec::IntoIter<&'static [u8]>,
        sent: Vec<u8>,
    }

    impl Read for Script {
        fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
            let Some(answer) = self.answers.next() else {
                return Ok(0);
            };
            buffer[..answer.len()].copy_from_slice(answer);
            Ok(answer.len())
        }
    }

    impl Write for Script {
        fn write(&mut self, buffer: &[u8]) -> Result<usize> {
            self.sent.extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn script(answers: Vec<&'static [u8]>) -> (Result<Duration>, String) {
        let Some(target) = Target::parse("https://example.com/204") else {
            panic!("target")
        };
        let mut script = Script {
            answers: answers.into_iter(),
            sent: Vec::new(),
        };
        let result = twice(&mut script, &target);
        (result, String::from_utf8_lossy(&script.sent).into_owned())
    }

    /// Сбой DNS в журнале не выдаёт себя за обрыв соединения.
    #[test]
    fn reasons_are_told_apart() {
        #[cfg(windows)]
        for code in [11001, 11002, 11004] {
            assert_eq!(
                why(&Error::from_raw_os_error(code)),
                "адрес не найден (DNS)"
            );
        }
        let android = Error::other("failed to lookup address information: No address");
        assert_eq!(why(&android), "адрес не найден (DNS)");
        let foreign = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert_eq!(why(&Error::other(foreign)), FOREIGN);
        assert_eq!(why(&ErrorKind::UnexpectedEof.into()), "соединение закрыто");
        assert_eq!(why(&ErrorKind::WouldBlock.into()), "нет ответа");
    }

    #[test]
    fn two_requests_over_one_connection() {
        const OK: &[u8] = b"HTTP/1.1 204 No Content\r\nDate: x\r\n\r\n";
        // Ответ может прийти по частям.
        let (result, sent) = script(vec![b"HTTP/1.1 204 No Con", b"tent\r\n\r\n", OK]);
        assert!(result.is_ok());
        assert_eq!(sent.matches("GET /204 HTTP/1.1\r\n").count(), 2);
        assert_eq!(sent.matches("Connection: keep-alive").count(), 2);
        // Второго ответа нет, страница вместо 204, пустота — сервер не работает.
        assert!(script(vec![OK]).0.is_err());
        assert!(script(vec![b"HTTP/1.1 200 OK\r\n\r\n", OK]).0.is_err());
        assert!(script(vec![]).0.is_err());
    }
}
