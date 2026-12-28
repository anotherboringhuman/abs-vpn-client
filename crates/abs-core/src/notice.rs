//! Подписанный файл владельца `app.json`: действующие домены подписки, откуда скачивать
//! приложение и какая версия последняя. Формат — `docs/app-json.md`, «Файл app.json».
//!
//! Файл лежит в нескольких местах (`config/app.json` → `updates.places`), и любое из них может
//! оказаться чужим: доверяем не месту, а подписи Ed25519. Открытый ключ вшит в приложение.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::{AppConfig, TODO};

/// Файл больше этого — точно не наш.
pub const MAX_NOTICE: usize = 64 * 1024;

/// Файл установки больше этого не бывает.
const MAX_FILE: u64 = 512 * 1024 * 1024;

/// Подписывается эта строка и сами данные: подпись от чего-то другого не подойдёт.
const CONTEXT: &[u8] = b"abs-vpn-notice-v1\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoticeError {
    /// Не наш файл: страница сайта, обрывок, ответ провайдера.
    #[error("это не файл app.json")]
    Format,
    #[error("подпись не подошла")]
    Signature,
    /// Подпись настоящая, но внутри то, чем пользоваться нельзя.
    #[error("недопустимое значение: {0}")]
    Content(&'static str),
    /// `updates.publicKey` ещё не заполнен.
    #[error("в приложении нет открытого ключа")]
    NoKey,
}

/// Незнакомые поля пропускаем: старое приложение должно понимать файл от новых версий.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    /// Растёт с каждой подписью. Файл с меньшим числом — старый, его не берём.
    pub seq: u64,
    /// Домены, с которых скачивать подписку. Пусто — вшитые в приложение.
    #[serde(default)]
    pub subscription_hosts: Vec<String>,
    /// Прежние домены: ключ с таким доменом принимаем, но обращаемся уже к действующим.
    #[serde(default)]
    pub old_subscription_hosts: Vec<String>,
    /// Папки, откуда скачивать приложение. Пусто — вшитые.
    #[serde(default)]
    pub downloads: Vec<String>,
    #[serde(default)]
    pub release: Option<Release>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    /// `windows-x64`, `android-arm64`, `android-armv7`.
    pub files: BTreeMap<String, File>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Deserialize)]
struct Envelope {
    data: String,
    sig: String,
}

/// Проверяет подпись и содержимое. `public_key` — `updates.publicKey` из `config/app.json`.
pub fn open(text: &[u8], public_key: &str) -> Result<Notice, NoticeError> {
    if public_key.trim().is_empty() || public_key.contains(TODO) {
        return Err(NoticeError::NoKey);
    }
    let key = STANDARD
        .decode(public_key.trim())
        .map_err(|_| NoticeError::NoKey)?;
    if text.len() > MAX_NOTICE {
        return Err(NoticeError::Format);
    }
    let envelope: Envelope = serde_json::from_slice(text).map_err(|_| NoticeError::Format)?;
    let data = STANDARD
        .decode(envelope.data)
        .map_err(|_| NoticeError::Format)?;
    let sig = STANDARD
        .decode(envelope.sig)
        .map_err(|_| NoticeError::Format)?;
    let mut signed = CONTEXT.to_vec();
    signed.extend_from_slice(&data);
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&signed, &sig)
        .map_err(|_| NoticeError::Signature)?;
    let notice: Notice =
        serde_json::from_slice(&data).map_err(|_| NoticeError::Content("не разбирается"))?;
    notice.check()?;
    Ok(notice)
}

impl Notice {
    fn check(&self) -> Result<(), NoticeError> {
        let hosts = [&self.subscription_hosts, &self.old_subscription_hosts];
        if !hosts.into_iter().flatten().all(|h| is_host(h)) {
            return Err(NoticeError::Content("домен подписки"));
        }
        if !self.downloads.iter().all(|url| is_folder(url)) {
            return Err(NoticeError::Content("адрес для скачивания"));
        }
        let Some(release) = &self.release else {
            return Ok(());
        };
        if version(&release.version).is_none() {
            return Err(NoticeError::Content("версия"));
        }
        if !release.files.values().all(File::is_sane) {
            return Err(NoticeError::Content("файл установки"));
        }
        Ok(())
    }

    /// Файл новой версии для этой платформы; `None` — обновляться не на что.
    pub fn update(&self, current: &str, platform: &str) -> Option<(&str, &File)> {
        let release = self.release.as_ref()?;
        (version(&release.version)? > version(current)?)
            .then(|| release.files.get(platform))
            .flatten()
            .map(|file| (release.version.as_str(), file))
    }
}

impl File {
    /// Это тот самый файл: размер и SHA-256 совпали.
    pub fn matches(&self, content: impl std::io::Read) -> bool {
        sha256(content)
            .is_ok_and(|(hex, size)| size == self.size && hex.eq_ignore_ascii_case(&self.sha256))
    }

    fn is_sane(&self) -> bool {
        // Имя становится частью адреса и пути на диске.
        let name = !self.name.starts_with('.')
            && self.name.len() <= 100
            && self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        let sha = self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit());
        name && !self.name.is_empty() && sha && (1..=MAX_FILE).contains(&self.size)
    }
}

/// SHA-256 всего, что отдаст `from`, и сколько это байт.
pub fn sha256(mut from: impl std::io::Read) -> std::io::Result<(String, u64)> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let (mut chunk, mut size) = (vec![0; 64 * 1024], 0u64);
    loop {
        let n = from.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hash.update(&chunk[..n]);
        size += n as u64;
    }
    let hash = hash.finish();
    let hex = hash.as_ref().iter().map(|b| format!("{b:02x}"));
    Ok((hex.collect(), size))
}

/// `1.2.3` → числа для сравнения.
fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.').map(|p| p.parse::<u32>().ok());
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

/// Обычное имя домена: без порта, пути и не IP-адрес.
fn is_host(host: &str) -> bool {
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'));
    plain
        && host.contains('.')
        && Url::parse(&format!("https://{host}/")).is_ok_and(|url| url.domain() == Some(host))
}

/// `https://…/`: к нему приписывается имя файла.
fn is_folder(text: &str) -> bool {
    Url::parse(text).is_ok_and(|url| {
        url.scheme() == "https"
            && url.domain().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.as_str() == text
            && text.ends_with('/')
    })
}

impl AppConfig {
    /// Настройки, в которых домены и адреса — из подписанного файла. Всё остальное вшитое.
    pub fn with_notice(&self, notice: &Notice) -> Self {
        let mut config = self.clone();
        if !notice.subscription_hosts.is_empty() {
            config.subscription_hosts = notice.subscription_hosts.clone();
        }
        // Ключ, выданный с любым из прежних доменов, остаётся ключом ABS VPN.
        let known = [
            &notice.old_subscription_hosts,
            &self.subscription_hosts,
            &self.old_subscription_hosts,
        ];
        let mut old = Vec::new();
        for host in known.into_iter().flatten() {
            if !config.subscription_hosts.contains(host) && !old.contains(host) {
                old.push(host.clone());
            }
        }
        config.old_subscription_hosts = old;
        if !notice.downloads.is_empty() {
            config.updates.downloads = notice.downloads.clone();
        }
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};
    use serde_json::{Value, json};

    /// Ключ только для тестов: из 32 одинаковых байт.
    fn pair(seed: u8) -> Ed25519KeyPair {
        match Ed25519KeyPair::from_seed_unchecked(&[seed; 32]) {
            Ok(pair) => pair,
            Err(e) => panic!("ключ: {e}"),
        }
    }

    fn public(pair: &Ed25519KeyPair) -> String {
        STANDARD.encode(pair.public_key().as_ref())
    }

    fn seal(pair: &Ed25519KeyPair, content: &Value) -> Vec<u8> {
        let data = content.to_string();
        let signed = [CONTEXT, data.as_bytes()].concat();
        json!({ "data": STANDARD.encode(&data), "sig": STANDARD.encode(pair.sign(&signed)) })
            .to_string()
            .into_bytes()
    }

    fn content() -> Value {
        json!({
            "seq": 7,
            "subscriptionHosts": ["new.example.com"],
            "oldSubscriptionHosts": ["middle.example.com"],
            "downloads": ["https://files.example.com/app/"],
            "release": { "version": "1.2.10", "files": {
                "windows-x64": { "name": "ABS-VPN-1.2.10-windows-x64-setup.exe", "sha256": "ab".repeat(32), "size": 40_000_000 }
            } },
            "fromTheFuture": { "a": 1 }
        })
    }

    #[test]
    fn signed_file_opens_and_unknown_fields_are_skipped() {
        let pair = pair(1);
        let Ok(notice) = open(&seal(&pair, &content()), &public(&pair)) else {
            panic!("должен открыться");
        };
        assert_eq!(notice.seq, 7);
        assert_eq!(notice.subscription_hosts, ["new.example.com"]);
        assert_eq!(
            notice.update("1.2.9", "windows-x64").map(|u| u.0),
            Some("1.2.10")
        );
        assert_eq!(notice.update("1.2.10", "windows-x64"), None);
        assert_eq!(notice.update("2.0.0", "windows-x64"), None);
        assert_eq!(notice.update("1.2.9", "android-arm64"), None);
    }

    /// Файл, подписанный `scripts/release.mjs`: формат у Rust и Node один.
    #[test]
    fn file_signed_by_the_release_script_opens() {
        let text = include_bytes!("../tests/data/notice.json");
        let key = include_str!("../tests/data/notice.pub");
        assert_eq!(open(text, key).map(|n| n.seq), Ok(1_798_000_000));
    }

    #[test]
    fn foreign_and_broken_files_are_refused() {
        let (ours, foreign) = (pair(1), pair(2));
        let key = public(&ours);
        let good = seal(&ours, &content());
        assert_eq!(
            open(&seal(&foreign, &content()), &key),
            Err(NoticeError::Signature)
        );
        // Подпись без приставки: например, от другой программы с тем же ключом.
        let data = content().to_string();
        let bare = json!({ "data": STANDARD.encode(&data), "sig": STANDARD.encode(ours.sign(data.as_bytes())) });
        assert_eq!(
            open(bare.to_string().as_bytes(), &key),
            Err(NoticeError::Signature)
        );
        let mut changed: Value = serde_json::from_slice(&good).unwrap_or_default();
        changed["data"] = STANDARD
            .encode(content().to_string().replace("new.", "bad."))
            .into();
        assert_eq!(
            open(changed.to_string().as_bytes(), &key),
            Err(NoticeError::Signature)
        );
        for junk in [
            "",
            "<!doctype html>",
            "{}",
            "[]",
            r#"{"data":"!","sig":""}"#,
        ] {
            assert_eq!(
                open(junk.as_bytes(), &key),
                Err(NoticeError::Format),
                "{junk}"
            );
        }
        assert_eq!(
            open(&vec![b' '; MAX_NOTICE + 1], &key),
            Err(NoticeError::Format)
        );
        assert_eq!(open(&good, "TODO"), Err(NoticeError::NoKey));
        assert_eq!(open(&good, ""), Err(NoticeError::NoKey));
    }

    #[test]
    fn dangerous_values_are_refused_even_when_signed() {
        let pair = pair(1);
        let key = public(&pair);
        let file = "/release/files/windows-x64";
        let cases = [
            ("/subscriptionHosts/0", json!("example.com:8443")),
            ("/subscriptionHosts/0", json!("example.com/path")),
            ("/subscriptionHosts/0", json!("10.0.0.1")),
            ("/subscriptionHosts/0", json!("")),
            ("/oldSubscriptionHosts/0", json!("user@example.com")),
            ("/downloads/0", json!("http://files.example.com/app/")),
            ("/downloads/0", json!("https://files.example.com/app")),
            ("/downloads/0", json!("https://files.example.com/app/?x=/")),
            ("/release/version", json!("1.2")),
            ("/release/version", json!("1.2.3-beta")),
            (&format!("{file}/name"), json!("../setup.exe")),
            (&format!("{file}/name"), json!("a b.exe")),
            (&format!("{file}/name"), json!("")),
            (&format!("{file}/sha256"), json!("ab")),
            (&format!("{file}/size"), json!(0)),
        ];
        for (path, value) in cases {
            let mut bad = content();
            if let Some(slot) = bad.pointer_mut(path) {
                *slot = value.clone();
            }
            let result = open(&seal(&pair, &bad), &key);
            assert!(
                matches!(result, Err(NoticeError::Content(_))),
                "{path} {value}: {result:?}"
            );
        }
    }

    #[test]
    fn only_the_exact_file_matches() {
        let file = |sha256: &str, size| File {
            name: "a.exe".into(),
            sha256: sha256.into(),
            size,
        };
        let abc = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert!(file(abc, 3).matches(&b"abc"[..]));
        assert!(!file(abc, 4).matches(&b"abc"[..]));
        assert!(!file(abc, 3).matches(&b"abd"[..]));
    }

    #[test]
    fn new_domains_replace_the_bundled_and_old_keys_still_fit() {
        let Ok(bundled) = AppConfig::bundled() else {
            panic!("config/app.json");
        };
        let pair = pair(1);
        let Ok(notice) = open(&seal(&pair, &content()), &public(&pair)) else {
            panic!("должен открыться");
        };
        let config = bundled.with_notice(&notice);
        assert_eq!(config.subscription_hosts, ["new.example.com"]);
        assert_eq!(config.old_subscription_hosts[0], "middle.example.com");
        assert!(
            config
                .old_subscription_hosts
                .contains(&bundled.subscription_hosts[0])
        );
        assert_eq!(config.updates.downloads, ["https://files.example.com/app/"]);
        // Пустой список ничего не ломает: остаются вшитые домены.
        let empty = Notice {
            subscription_hosts: vec![],
            downloads: vec![],
            ..notice
        };
        let config = bundled.with_notice(&empty);
        assert_eq!(config.subscription_hosts, bundled.subscription_hosts);
        assert_eq!(config.updates.downloads, bundled.updates.downloads);
    }
}
