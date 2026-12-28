//! Вопрос ядру «куда пойдёт этот сайт» (`docs/core.md`, «Сверка маршрутов»).
//!
//! Ядро с копией конфига уже запущено (`abs_core::route`), выходов наружу у него нет. Отправляем
//! ему такое же начало разговора, как настоящие программы: по нему ядро узнаёт имя сайта
//! и протокол. Ответа не ждём: решение ядро пишет в журнал.

use std::io::{Error, Read as _, Result, Write as _};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use abs_core::route::{Hit, Kind, Plan, Query, USER};
use rustls::pki_types::ServerName;
use rustls::quic::{Keys, Version};
use rustls::{ClientConfig, ClientConnection, Side};

use crate::{Entry, Timed, odd, sign_in, tls_config};

const STEP: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(30);

/// Имя в приветствии TLS. Для адреса имени нет, как и у браузера.
fn server_name(query: &Query) -> Result<ServerName<'static>> {
    match &query.host {
        Some(host) => ServerName::try_from(host.clone()).map_err(|_| odd("имя")),
        None => Ok(ServerName::IpAddress(query.ip.into())),
    }
}

fn tls_hello(config: &Arc<ClientConfig>, query: &Query) -> Result<Vec<u8>> {
    let mut connection =
        ClientConnection::new(Arc::clone(config), server_name(query)?).map_err(Error::other)?;
    let mut hello = Vec::new();
    connection.write_tls(&mut hello)?;
    Ok(hello)
}

/// Целое переменной длины из QUIC, всегда в двух байтах (до 16383).
fn two_bytes(value: usize) -> Result<[u8; 2]> {
    let value = u16::try_from(value).map_err(|_| odd("QUIC"))?;
    if value > 0x3fff {
        return Err(odd("QUIC"));
    }
    Ok((value | 0x4000).to_be_bytes())
}

/// Первый пакет QUIC версии 1 (RFC 9000, 9001): приветствие TLS, дополненное до 1200 байт.
fn quic_hello(config: &Arc<ClientConfig>, query: &Query) -> Result<Vec<u8>> {
    const SIZE: usize = 1200;
    const NUMBER: usize = 4;
    let id = [0x5a, 0x1c, 0x33, 0x07, 0x91, 0xe4, 0x28, 0x6f];
    let mut connection = rustls::quic::ClientConnection::new(
        Arc::clone(config),
        Version::V1,
        server_name(query)?,
        // Параметр initial_source_connection_id, пустой.
        vec![0x0f, 0x00],
    )
    .map_err(Error::other)?;
    let mut hello = Vec::new();
    let _ = connection.write_hs(&mut hello);
    let suite = config
        .crypto_provider()
        .cipher_suites
        .iter()
        .find(|s| s.suite() == rustls::CipherSuite::TLS13_AES_128_GCM_SHA256)
        .and_then(|s| s.tls13())
        .and_then(|s| s.quic_suite())
        .ok_or(odd("QUIC"))?;
    let keys = Keys::initial(Version::V1, suite.suite, suite.quic, &id, Side::Client);

    let mut packet = vec![0xc3, 0, 0, 0, 1, 8];
    packet.extend_from_slice(&id);
    // Нет ни своего номера соединения, ни жетона.
    packet.extend_from_slice(&[0, 0]);
    let number_at = packet.len() + 2;
    packet.extend_from_slice(&two_bytes(SIZE - number_at)?);
    packet.extend_from_slice(&[0; NUMBER]);
    let header = packet.clone();

    // Кадр CRYPTO с начала потока, остальное — кадры PADDING (нули).
    let mut payload = vec![0x06, 0x00];
    payload.extend_from_slice(&two_bytes(hello.len())?);
    payload.extend_from_slice(&hello);
    let room = SIZE - header.len() - keys.local.packet.tag_len();
    if payload.len() > room {
        return Err(odd("QUIC"));
    }
    payload.resize(room, 0);
    let tag = keys
        .local
        .packet
        .encrypt_in_place(0, &header, &mut payload)
        .map_err(Error::other)?;
    packet.extend_from_slice(&payload);
    packet.extend_from_slice(tag.as_ref());
    let sample_at = number_at + 4;
    let sample = packet[sample_at..sample_at + keys.local.header.sample_len()].to_vec();
    let (head, tail) = packet.split_at_mut(number_at);
    keys.local
        .header
        .encrypt_in_place(&sample, &mut head[0], &mut tail[..NUMBER])
        .map_err(Error::other)?;
    Ok(packet)
}

/// Приветствие клиента BitTorrent.
fn torrent_hello() -> Vec<u8> {
    let mut hello = b"\x13BitTorrent protocol".to_vec();
    hello.resize(68, 0);
    hello
}

/// Просит вход SOCKS5 о соединении (`1`) или обмене UDP (`3`). Ответ — адрес для UDP.
fn command(stream: &mut Timed, command: u8, to: SocketAddrV4) -> Result<u16> {
    let mut request = vec![5, command, 0, 1];
    request.extend_from_slice(&to.ip().octets());
    request.extend_from_slice(&to.port().to_be_bytes());
    stream.write_all(&request)?;
    let mut answer = [0u8; 10];
    stream.read_exact(&mut answer)?;
    if answer[1] != 0 || answer[3] != 1 {
        return Err(odd("ядро отказало"));
    }
    Ok(u16::from_be_bytes([answer[8], answer[9]]))
}

/// Пока значение живо, соединения открыты.
struct Asked {
    _tcp: Timed,
    _udp: Option<UdpSocket>,
}

fn send(entry: &Entry, tls: &Arc<ClientConfig>, query: &Query, kind: Kind) -> Result<Asked> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, entry.port));
    let mut tcp = Timed {
        stream: TcpStream::connect_timeout(&address, STEP)?,
        deadline: Instant::now() + STEP,
    };
    sign_in(&mut tcp, USER, entry.password.expose())?;
    let to = SocketAddrV4::new(query.ip, kind.port());
    let udp = match kind {
        Kind::Site | Kind::Torrent => {
            command(&mut tcp, 1, to)?;
            tcp.write_all(&match kind {
                Kind::Torrent => torrent_hello(),
                _ => tls_hello(tls, query)?,
            })?;
            None
        }
        Kind::Quic => {
            let any = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
            let port = command(&mut tcp, 3, any)?;
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            let mut packet = vec![0, 0, 0, 1];
            packet.extend_from_slice(&to.ip().octets());
            packet.extend_from_slice(&to.port().to_be_bytes());
            packet.extend_from_slice(&quic_hello(tls, query)?);
            socket.send_to(&packet, (Ipv4Addr::LOCALHOST, port))?;
            Some(socket)
        }
    };
    Ok(Asked {
        _tcp: tcp,
        _udp: udp,
    })
}

/// Задаёт все вопросы по очереди. `log` — журнал ядра с самого запуска.
pub fn ask(plan: &Plan, entry: &Entry, query: &Query, log: &dyn Fn() -> String) -> Vec<Hit> {
    let tls = tls_config();
    Kind::ALL
        .into_iter()
        .map(|kind| {
            let Ok(Ok(_asked)) = tls.as_ref().map(|tls| send(entry, tls, query, kind)) else {
                return Plan::silent(kind);
            };
            let deadline = Instant::now() + STEP;
            loop {
                if let Some(hit) = plan.hit(&log(), query, kind) {
                    return hit;
                }
                if Instant::now() >= deadline {
                    return Plan::silent(kind);
                }
                std::thread::sleep(POLL);
            }
        })
        .collect()
}

/// Ждёт, пока ядро откроет вход.
pub fn wait_open(port: u16, time: Duration) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let deadline = Instant::now() + time;
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok() {
            return true;
        }
        std::thread::sleep(POLL);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hellos_look_real() {
        let Ok(tls) = tls_config() else { panic!("tls") };
        let Some(query) = Query::new("example.com", Ipv4Addr::new(8, 8, 8, 8)) else {
            panic!("query")
        };
        let hello = tls_hello(&tls, &query).unwrap_or_default();
        assert_eq!(hello.get(..2), Some(&[0x16, 0x03][..]));
        assert!(hello.windows(11).any(|w| w == b"example.com"));
        // Имя в QUIC зашифровано: понимает ли его ядро, проверяет `abs-service/tests/route.rs`.
        let packet = quic_hello(&tls, &query).unwrap_or_default();
        assert_eq!(packet.len(), 1200);
        assert_eq!(torrent_hello().len(), 68);
    }
}
