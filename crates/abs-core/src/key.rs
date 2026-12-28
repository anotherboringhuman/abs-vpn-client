//! Ключ (ссылка на подписку): проверка домена, ссылки `absvpn://`, маска для экрана,
//! id устройства, заголовки запроса и очистка строк лога от секретов.

use regex::Regex;
use url::Url;

use crate::config::AppConfig;
use crate::secret::Secret;

/// Схема ссылок из бота: `absvpn://import/https://…`.
pub const SCHEME: &str = "absvpn";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// Не ссылка, чужой домен, `vless://` и тому подобное.
    #[error("это не ключ ABS VPN")]
    Invalid,
}

/// Проверенный ключ: `https://<домен из subscriptionHosts>/<путь>`.
pub type Key = Secret<String>;

/// Проверяет то, что вставил человек или передала ссылка `absvpn://`, и возвращает ключ.
pub fn parse_key(input: &str, app: &AppConfig) -> Result<Key, KeyError> {
    let input = input.trim();
    let text = from_deep_link(input).unwrap_or_else(|| input.to_string());
    if text.chars().any(char::is_whitespace) {
        return Err(KeyError::Invalid);
    }
    let url = Url::parse(&text).map_err(|_| KeyError::Invalid)?;
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let host_ok = app
        .subscription_hosts
        .iter()
        .chain(&app.old_subscription_hosts)
        .any(|h| h.eq_ignore_ascii_case(&host));
    let path_ok = url.path().trim_matches('/').len() >= 2;
    if url.scheme() != "https"
        || !host_ok
        || !path_ok
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(KeyError::Invalid);
    }
    let mut url = url;
    url.set_fragment(None);
    Ok(Secret::new(url.to_string()))
}

/// Похоже на ссылку подписки, только домен может быть незнакомым.
pub fn looks_like_link(input: &str) -> bool {
    let input = input.trim();
    let text = from_deep_link(input).unwrap_or_else(|| input.to_string());
    !text.chars().any(char::is_whitespace)
        && Url::parse(&text).is_ok_and(|url| {
            url.scheme() == "https"
                && url.domain().is_some_and(|host| host.contains('.'))
                && url.path().trim_matches('/').len() >= 2
        })
}

/// Ключ с каждым действующим доменом: их пробуем по очереди. Первым — домен самого ключа, если
/// он ещё действует. К прежним доменам не обращаемся: домен мог достаться чужому человеку.
pub fn addresses(key: &Key, app: &AppConfig) -> Vec<Key> {
    let Ok(url) = Url::parse(key.expose()) else {
        return Vec::new();
    };
    let own = url.host_str().unwrap_or("");
    let hosts = &app.subscription_hosts;
    let (first, rest): (Vec<_>, Vec<_>) = hosts.iter().partition(|h| h.eq_ignore_ascii_case(own));
    first
        .into_iter()
        .chain(rest)
        .filter_map(|host| {
            let mut url = url.clone();
            url.set_host(Some(host)).ok()?;
            Some(Secret::new(url.to_string()))
        })
        .collect()
}

/// Ссылка из бота. Поддерживаем `absvpn://import/<ключ>`, `absvpn://add/<ключ>`,
/// `absvpn://import?url=<ключ в кодировке URL>` и `absvpn://<ключ>`.
pub fn from_deep_link(input: &str) -> Option<String> {
    let prefix = format!("{SCHEME}://");
    let head = input.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(&prefix) {
        return None;
    }
    let rest = &input[prefix.len()..];

    if let Ok(link) = Url::parse(input)
        && let Some((_, value)) = link.query_pairs().find(|(k, _)| k == "url")
    {
        return Some(value.into_owned());
    }
    let rest = ["import/", "add/"]
        .iter()
        .find_map(|p| strip_prefix_ignore_case(rest, p))
        .unwrap_or(rest);
    let lower = rest.to_ascii_lowercase();
    // Система передаёт ссылку уже разобранной по стандарту URL, и `absvpn://https://…`
    // приходит как `absvpn://https//…`: двоеточие пропадает. Возвращаем его.
    if lower.starts_with("https//") {
        return Some(format!("https://{}", &rest["https//".len()..]));
    }
    if lower.starts_with("https%3a") {
        return percent_encoding::percent_decode_str(rest)
            .decode_utf8()
            .ok()
            .map(|s| s.into_owned());
    }
    Some(rest.to_string())
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// `https://page2.…/7Kp2••••a8f3`: видно, какой ключ, но не сам ключ.
pub fn mask(key: &Key) -> String {
    let Ok(url) = Url::parse(key.expose()) else {
        return "••••".into();
    };
    let head = url
        .host_str()
        .and_then(|h| h.split('.').next())
        .unwrap_or("");
    let token = url
        .path_segments()
        .and_then(|mut s| s.rfind(|p| !p.is_empty()))
        .unwrap_or("");
    let chars: Vec<char> = token.chars().collect();
    if chars.len() > 8 {
        let start: String = chars[..4].iter().collect();
        let end: String = chars[chars.len() - 4..].iter().collect();
        format!("https://{head}.…/{start}••••{end}")
    } else {
        format!("https://{head}.…")
    }
}

const HWID_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Постоянный id устройства для `x-hwid`: 32 символа `A-Z a-z 0-9` из случайных байт.
pub fn make_hwid(random: &[u8; 32]) -> String {
    random
        .iter()
        .map(|b| char::from(HWID_ALPHABET[usize::from(*b) % HWID_ALPHABET.len()]))
        .collect()
}

/// `x-hwid` подходит панели: 10–64 символа из `a-z A-Z 0-9 = -`.
pub fn is_valid_hwid(hwid: &str) -> bool {
    (10..=64).contains(&hwid.len())
        && hwid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'=' || b == b'-')
}

/// Устройство для заголовков `x-device-os`, `x-ver-os`, `x-device-model`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub os: String,
    pub os_version: String,
    pub model: String,
}

/// Заголовки запроса подписки (`docs/subscription.md`, «Запрос»).
pub fn request_headers(
    app: &AppConfig,
    version: &str,
    hwid: &str,
    device: &Device,
) -> Vec<(&'static str, String)> {
    vec![
        ("User-Agent", app.user_agent.replace("{version}", version)),
        ("Accept", "application/json".into()),
        ("x-hwid", hwid.into()),
        ("x-device-os", header_text(&device.os)),
        ("x-ver-os", header_text(&device.os_version)),
        ("x-device-model", header_text(&device.model)),
    ]
}

/// Значение заголовка: только видимые ASCII-символы и пробел, не длиннее 64.
fn header_text(value: &str) -> String {
    let text: String = value
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(64)
        .collect();
    let text = text.trim();
    if text.is_empty() {
        "unknown".into()
    } else {
        text.into()
    }
}

/// Убирает из строки лога всё, похожее на ссылку, UUID, IP-адрес или длинный токен.
/// Вторая линия защиты: в лог и так пишутся только id сервера, протокол и коды ошибок.
#[derive(Debug)]
pub struct Redactor {
    patterns: Vec<Regex>,
}

impl Redactor {
    pub fn new() -> Result<Self, regex::Error> {
        Ok(Self {
            patterns: vec![
                Regex::new(r"(?i)\b[a-z][a-z0-9+.-]*://\S+")?,
                Regex::new(
                    r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b",
                )?,
                Regex::new(r"\b\d{1,3}(?:\.\d{1,3}){3}\b")?,
                // IPv6: сокращённый («2001:db8::1») и полный.
                Regex::new(
                    r"(?i)(?:\b[0-9a-f]{1,4}(?::[0-9a-f]{1,4})*)?::(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4})*)?",
                )?,
                Regex::new(r"(?i)\b(?:[0-9a-f]{1,4}:){2,7}[0-9a-f]{1,4}\b")?,
                Regex::new(r"(?i)\b(?:[a-z0-9-]+\.)+[a-z]{2,}\b")?,
                Regex::new(r"[A-Za-z0-9_=+/-]{20,}")?,
            ],
        })
    }

    pub fn clean(&self, line: &str) -> String {
        self.patterns.iter().fold(line.to_string(), |text, re| {
            re.replace_all(&text, "***").into_owned()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AppConfig {
        let Ok(config) = AppConfig::bundled() else {
            panic!("bundled config");
        };
        config
    }

    fn host() -> String {
        app().subscription_hosts[0].clone()
    }

    #[test]
    fn accepts_our_links() {
        let key = format!("https://{}/AbCdEf123456", host());
        let parsed = parse_key(&format!("  {key}\n"), &app()).map(|k| k.expose().clone());
        assert_eq!(parsed, Ok(key.clone()));
        let upper = format!("HTTPS://{}/AbCdEf123456", host().to_uppercase());
        assert_eq!(
            parse_key(&upper, &app()).map(|k| k.expose().clone()),
            Ok(key)
        );
    }

    #[test]
    fn old_domains_are_accepted_but_only_current_are_asked() {
        let mut config = app();
        config.subscription_hosts = vec!["a.example.com".into(), "b.example.com".into()];
        config.old_subscription_hosts = vec!["old.example.com".into()];
        let ask = |key: &str| -> Vec<String> {
            let Ok(key) = parse_key(key, &config) else {
                panic!("ключ должен подойти");
            };
            let found = addresses(&key, &config);
            found.iter().map(|k| k.expose().clone()).collect()
        };
        assert_eq!(
            ask("https://old.example.com/sub/AbCdEf"),
            [
                "https://a.example.com/sub/AbCdEf",
                "https://b.example.com/sub/AbCdEf"
            ]
        );
        // Свой домен ключа — первым.
        assert_eq!(
            ask("https://b.example.com/AbCdEf"),
            [
                "https://b.example.com/AbCdEf",
                "https://a.example.com/AbCdEf"
            ]
        );
        assert!(looks_like_link("https://other.example.com/AbCdEf"));
        assert!(looks_like_link(
            "absvpn://import/https://other.example.com/AbCdEf"
        ));
        for no in [
            "",
            "привет",
            "https://10.0.0.1/abc",
            "http://a.example.com/abc",
            "vless://x@y",
        ] {
            assert!(!looks_like_link(no), "{no}");
        }
    }

    #[test]
    fn rejects_everything_else() {
        let h = host();
        for bad in [
            String::new(),
            "привет".into(),
            "vless://00000000-0000-4000-8000-000000000001@s1.example.com:443?security=reality#DE"
                .into(),
            "https://example.com/AbCdEf123456".into(),
            format!("http://{h}/AbCdEf123456"),
            format!("https://{h}/"),
            format!("https://{h}"),
            format!("https://{h}.evil.com/AbCdEf123456"),
            format!("https://evil.com/{h}/AbCdEf123456"),
            format!("https://user@{h}/AbCdEf123456"),
            format!("https://{h}:8443/AbCdEf123456"),
            format!("https://{h}/Ab Cd"),
        ] {
            assert_eq!(parse_key(&bad, &app()), Err(KeyError::Invalid), "{bad}");
        }
    }

    #[test]
    fn deep_links() {
        let key = format!("https://{}/AbCdEf123456", host());
        let encoded: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
        for link in [
            format!("absvpn://import/{key}"),
            format!("ABSVPN://add/{key}"),
            format!("absvpn://import?url={encoded}"),
            format!("absvpn://import/{encoded}"),
            format!("absvpn://{key}"),
        ] {
            assert_eq!(
                parse_key(&link, &app()).map(|k| k.expose().clone()),
                Ok(key.clone()),
                "{link}"
            );
            // Так ссылку отдаёт плагин deep-link: уже разобранной по стандарту URL.
            let Ok(normalized) = Url::parse(&link) else {
                panic!("{link} is a URL")
            };
            assert_eq!(
                parse_key(normalized.as_str(), &app()).map(|k| k.expose().clone()),
                Ok(key.clone()),
                "{normalized}"
            );
        }
        assert_eq!(
            parse_key("absvpn://import/vless://x@y", &app()),
            Err(KeyError::Invalid)
        );
    }

    #[test]
    fn masked_key_hides_token() {
        let key = Secret::new(format!("https://{}/7Kp2xQ9mLr4Wd1Ze8a8f3", host()));
        let masked = mask(&key);
        assert!(masked.ends_with("/7Kp2••••a8f3"), "{masked}");
        assert!(!masked.contains("xQ9m"));
    }

    #[test]
    fn hwid_fits_panel_rules() {
        let id = make_hwid(&[200; 32]);
        assert_eq!(id.len(), 32);
        assert!(is_valid_hwid(&id));
        assert!(!is_valid_hwid("short"));
        assert!(!is_valid_hwid("has space in the middle"));
    }

    #[test]
    fn headers_are_ascii() {
        let device = Device {
            os: "Android".into(),
            os_version: "15".into(),
            model: "Pixel 9 «Pro»".into(),
        };
        let headers = request_headers(&app(), "0.3.0", "abcdefghijklmnop", &device);
        assert!(headers.contains(&("User-Agent", "ABS-VPN/0.3.0".into())));
        assert!(headers.contains(&("x-device-model", "Pixel 9 Pro".into())));
        assert!(headers.iter().all(|(_, v)| v.is_ascii()));
    }

    #[test]
    fn redactor_removes_secrets() {
        let Ok(r) = Redactor::new() else {
            panic!("regexes compile")
        };
        let line = format!(
            "ошибка https://{}/7Kp2xQ9mLr4Wd1Ze8a8f3 id 00000000-0000-4000-8000-000000000001 адрес 192.0.2.7 и s1.example.com, токен Z84J2IelR9ch3k8VtlVhhs5ycBUlXA7wHBWcBrjqnAw, сервер s0123456789abcdef VLESS",
            host()
        );
        let clean = r.clean(&line);
        for secret in [
            "7Kp2",
            "page2",
            "00000000-",
            "192.0.2.7",
            "example.com",
            "Z84J2",
        ] {
            assert!(!clean.contains(secret), "{clean}");
        }
        assert!(clean.contains("сервер s0123456789abcdef VLESS"), "{clean}");
        for address in [
            "2001:db8::1",
            "2001:db8:c17:1234::2",
            "2001:db8:0:0:0:0:0:7",
            "2001:db8:c17:1234::",
            "fe80::1",
        ] {
            let clean = r.clean(&format!("dial tcp [{address}]:443: refused"));
            assert_eq!(clean, "dial tcp [***]:443: refused", "{address}");
        }
        assert_eq!(r.clean("адрес ::ffff:192.0.2.7"), "адрес ***:***");
    }
}
