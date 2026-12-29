//! Загрузка подписки: один GET с заголовками из `abs_core::key::request_headers`. И загрузка
//! открытых файлов (список адресов, новая версия): без ключа, id устройства и имени приложения.
//!
//! TLS — rustls с корневыми сертификатами Mozilla (webpki-roots) и криптографией ring:
//! одинаково на Windows и Android, без системных библиотек и Java.

use std::io::Read as _;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use abs_core::subscription::MAX_BODY;
use ureq::Agent;
use ureq::config::ConfigBuilder;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Что вернула панель.
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Почему не скачалось. Текст ошибки без адреса: в лог он не попадает.
#[derive(Debug)]
pub enum FetchError {
    /// Нет сети, DNS не ответил, соединение оборвалось или не успело.
    Offline(&'static str),
    /// Сеть есть, но ответ не получилось прочитать: TLS, ответ больше 16 МБ, сбой протокола.
    Failed(&'static str),
}

impl FetchError {
    pub fn why(&self) -> &'static str {
        match self {
            Self::Offline(why) | Self::Failed(why) => why,
        }
    }
}

// ring, а не aws-lc-rs: aws-lc-rs под Android требует CMake и NASM в сборке. Rustls помечает ring
// устаревшим только потому, что в нём нет постквантового обмена ключами; TLS 1.3 и 1.2 работают.
#[allow(deprecated)]
fn secure() -> ConfigBuilder<ureq::typestate::AgentScope> {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        // Чужая программа могла задать прокси переменной среды: он нам не нужен.
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(10)))
}

fn agent() -> Agent {
    secure()
        // Ключ и id устройства не должны уйти на другой адрес по перенаправлению.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// Агент для открытых файлов. Перенаправления можно: содержимое проверяется подписью и SHA-256.
fn plain(total: Duration) -> Agent {
    secure()
        // Без шифрования — только при проверке обновлений на своём компьютере.
        .https_only(!abs_core::config::TEST_UPDATES)
        .max_redirects(3)
        // Без этого заголовка защита сайта может ответить отказом. Имя приложения не выдаём.
        .user_agent("Mozilla/5.0")
        .timeout_global(Some(total))
        .build()
        .into()
}

/// Небольшой открытый файл целиком.
pub fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, FetchError> {
    let mut response = plain(Duration::from_secs(20))
        .get(url)
        .call()
        .map_err(classify)?;
    response
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec()
        .map_err(classify)
}

/// Большой открытый файл по кускам. Столько ждём следующий кусок, прежде чем сдаться.
const IDLE: Duration = Duration::from_secs(30);

/// Скачивает не больше `size` байт и отдаёт их в `on_chunk`. Медленная сеть не мешает, пока
/// данные идут.
pub fn download(
    url: &str,
    size: u64,
    mut on_chunk: impl FnMut(&[u8]) -> Result<(), &'static str>,
) -> Result<(), FetchError> {
    type Chunk = Result<Vec<u8>, FetchError>;
    let (send, receive) = mpsc::sync_channel::<Chunk>(8);
    let url = url.to_string();
    let read = move || {
        let run = || -> Result<(), FetchError> {
            let response = plain(Duration::from_secs(3600))
                .get(&url)
                .call()
                .map_err(classify)?;
            let mut body = response
                .into_body()
                .into_with_config()
                .limit(size + 1)
                .reader();
            loop {
                let mut chunk = vec![0; 64 * 1024];
                let n = body
                    .read(&mut chunk)
                    .map_err(|_| FetchError::Offline("соединение оборвалось"))?;
                chunk.truncate(n);
                // Получатель ушёл: он уже сдался.
                if n == 0 || send.send(Ok(chunk)).is_err() {
                    return Ok(());
                }
            }
        };
        if let Err(e) = run() {
            let _ = send.send(Err(e));
        }
    };
    std::thread::Builder::new()
        .name("download".into())
        .spawn(read)
        .map_err(|_| FetchError::Failed("поток не создался"))?;
    loop {
        match receive.recv_timeout(IDLE) {
            Ok(chunk) => on_chunk(&chunk?).map_err(FetchError::Failed)?,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(FetchError::Offline("нет ответа"));
            }
        }
    }
}

pub fn get(url: &str, headers: &[(&str, String)]) -> Result<Response, FetchError> {
    let mut request = agent().get(url);
    for (name, value) in headers {
        request = request.header(*name, value.as_str());
    }
    let mut response = request.call().map_err(classify)?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY as u64)
        .read_to_string()
        .map_err(classify)?;
    Ok(Response {
        status,
        headers,
        body,
    })
}

fn classify(error: ureq::Error) -> FetchError {
    use ureq::Error as E;
    match error {
        E::HostNotFound => FetchError::Offline("адрес не найден (DNS)"),
        E::ConnectionFailed => FetchError::Offline("не удалось соединиться"),
        E::Timeout(_) => FetchError::Offline("нет ответа"),
        // Ошибка сертификата приходит из рукопожатия как io::Error с rustls::Error внутри.
        E::Io(e) if e.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()) => {
            FetchError::Failed(abs_probe::why(&e))
        }
        // Сюда же попадает и DNS: имя не нашлось — это тоже io::Error.
        E::Io(e) => FetchError::Offline(abs_probe::why(&e)),
        E::StatusCode(404) => FetchError::Failed("файла там нет (404)"),
        E::StatusCode(_) => FetchError::Failed("сервер ответил ошибкой"),
        E::BodyExceedsLimit(_) => FetchError::Failed("слишком большой ответ"),
        E::Tls(_) | E::Rustls(_) => FetchError::Failed("ошибка TLS"),
        _ => FetchError::Failed("ошибка HTTP"),
    }
}
