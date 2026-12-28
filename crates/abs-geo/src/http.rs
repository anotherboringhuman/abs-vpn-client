//! Загрузка по HTTPS. Сертификаты — Mozilla (webpki-roots), криптография ring, как у подписки.
//!
//! Куда идут соединения, решает тот, кто вызывает: базы качаются только через VPN. На Android
//! к сети VPN привязан весь процесс, а служба Windows даёт свой способ соединяться (`Dial`).

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, RustlsConnector, Transport,
};
use ureq::{Agent, config::Config};

use crate::Fetch;

const CONNECT: Duration = Duration::from_secs(10);
/// На один файл.
const TOTAL: Duration = Duration::from_secs(120);

/// Как узнавать адреса и соединяться.
pub trait Dial: Send + Sync + 'static {
    fn resolve(&self, host: &str) -> Result<Ipv4Addr, String>;
    fn connect(&self, to: SocketAddr, timeout: Duration) -> Result<TcpStream, String>;
}

pub struct Http(Agent);

// Устаревшим ring называют за отсутствие постквантовых алгоритмов: см. `src-tauri/src/http.rs`.
#[allow(deprecated)]
fn config() -> Config {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        // Действует и на перенаправления: GitHub отдаёт файлы с другого адреса.
        .https_only(true)
        .max_redirects(5)
        // Ни прокси из окружения, ни имени приложения в запросе.
        .proxy(None)
        .user_agent("")
        .timeout_connect(Some(CONNECT))
        .timeout_global(Some(TOTAL))
        .build()
}

impl Http {
    /// Обычные соединения процесса.
    pub fn plain() -> Self {
        Self(config().into())
    }

    /// Все соединения и поиск имён — через `dial`.
    pub fn through(dial: impl Dial) -> Self {
        let dial = Arc::new(dial);
        let connector =
            ().chain(Tcp(Arc::clone(&dial) as Arc<dyn Dial>))
                .chain(RustlsConnector::default());
        Self(Agent::with_parts(config(), connector, Names(dial)))
    }
}

impl Fetch for Http {
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        let fail = |e: ureq::Error| match e {
            ureq::Error::StatusCode(code) => format!("ответ {code}"),
            ureq::Error::HostNotFound => "адрес не найден".into(),
            ureq::Error::Timeout(_) => "нет ответа".into(),
            ureq::Error::BodyExceedsLimit(_) => "файл слишком большой".into(),
            _ => "соединение не удалось".to_string(),
        };
        let mut response = self.0.get(url).call().map_err(fail)?;
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(fail)
    }
}

struct Tcp(Arc<dyn Dial>);

impl std::fmt::Debug for Tcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tcp")
    }
}

fn refused(why: String) -> ureq::Error {
    ureq::Error::Io(std::io::Error::other(why))
}

#[derive(Debug)]
struct Wire {
    stream: TcpStream,
    buffers: LazyBuffers,
}

/// Чтение или запись не уложились в срок: на Windows и Linux это разные ошибки.
fn late(error: std::io::Error, timeout: NextTimeout) -> ureq::Error {
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => ureq::Error::Timeout(timeout.reason),
        _ => ureq::Error::Io(error),
    }
}

impl Transport for Wire {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let timeout = timeout.for_write();
        self.stream
            .set_write_timeout(timeout.not_zero().map(|t| *t))?;
        let output = &self.buffers.output()[..amount];
        self.stream.write_all(output).map_err(|e| late(e, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let timeout = timeout.for_read();
        self.stream
            .set_read_timeout(timeout.not_zero().map(|t| *t))?;
        let read = self
            .stream
            .read(self.buffers.input_append_buf())
            .map_err(|e| late(e, timeout))?;
        self.buffers.input_appended(read);
        Ok(read > 0)
    }

    /// Соединения не переиспользуем: файлов четыре в сутки.
    fn is_open(&mut self) -> bool {
        false
    }
}

impl Connector for Tcp {
    type Out = Wire;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let to = *details.addrs.first().ok_or(ureq::Error::HostNotFound)?;
        let time = details
            .timeout
            .not_zero()
            .map_or(CONNECT, |t| *t)
            .min(CONNECT);
        let stream = self.0.connect(to, time).map_err(refused)?;
        let buffers = LazyBuffers::new(
            details.config.input_buffer_size(),
            details.config.output_buffer_size(),
        );
        let _ = buffers.can_use_input();
        Ok(Some(Wire { stream, buffers }))
    }
}

struct Names<D>(Arc<D>);

impl<D> std::fmt::Debug for Names<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Names")
    }
}

impl<D: Dial> Resolver for Names<D> {
    fn resolve(
        &self,
        uri: &Uri,
        _: &Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let ip = self
            .0
            .resolve(host)
            .map_err(|_| ureq::Error::HostNotFound)?;
        let mut found = self.empty();
        found.push(SocketAddr::from((ip, uri.port_u16().unwrap_or(443))));
        Ok(found)
    }
}
