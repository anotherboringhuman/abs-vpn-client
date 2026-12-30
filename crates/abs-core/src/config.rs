//! Настройки приложения из `config/app.json`: ссылки, домен подписки, секции, метки.
//!
//! Файл вшивается в приложение при сборке. Незаполненные поля помечены строкой `TODO`:
//! в тестовой сборке это предупреждение, в настоящем релизе — ошибка (см. `src-tauri/build.rs`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Текст `config/app.json` на момент сборки.
pub const APP_JSON: &str = include_str!("../../../config/app.json");

/// Тестовая сборка для проверки обновлений: файл лежит на своём компьютере.
pub const TEST_UPDATES: bool = cfg!(abs_test_updates);

/// Номер последнего `app.json`, подписанного до этой сборки. Файл старее не берём: в нём могут быть
/// домены, от которых владелец уже отказался. В тестовых сборках — 0.
pub fn oldest_notice() -> u64 {
    option_env!("ABS_NOTICE_SEQ")
        .and_then(|seq| seq.parse().ok())
        .unwrap_or(0)
}

/// Метка незаполненного поля.
pub const TODO: &str = "TODO";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppConfig {
    pub name: String,
    pub application_id: String,
    /// `{version}` подставляется версией приложения.
    pub user_agent: String,
    /// Домены подписки. Действующий список может прийти в подписанном файле (`notice`).
    pub subscription_hosts: Vec<String>,
    /// Прежние домены: ключ с таким доменом принимаем, но обращаемся к `subscription_hosts`.
    pub old_subscription_hosts: Vec<String>,
    pub updates: Updates,
    pub links: Links,
    pub best_location: BestLocation,
    pub default_section: Localized,
    pub sections: Vec<Section>,
    /// Секции, которых в панели нет: серверы с общим началом названия.
    pub subsections: Vec<Subsection>,
    /// Серверы для мобильного интернета. Скрывает их интерфейс (`src/state/servers.ts`).
    pub lte: BestLocation,
    pub markers: Vec<Marker>,
    /// Правила для сайтов вместо правил панели (`routing`). Действует первый подходящий профиль.
    pub routing: Vec<Profile>,
    /// Раздел `dns` ядра вместо присланного панелью (`routing`): как есть, в формате Xray.
    pub dns: serde_json::Map<String, serde_json::Value>,
    /// Замены категорий геобаз: `geoip:ru` → `geoip:direct`.
    pub geo_aliases: BTreeMap<String, String>,
    pub probe: Probe,
}

/// Подписанный файл с доменами и последней версией (`notice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Updates {
    /// Открытый ключ Ed25519, base64. Создаёт `node scripts/release.mjs keys`.
    pub public_key: String,
    /// Где лежит файл: одинаковый во всех местах, хватает любого доступного.
    pub places: Vec<String>,
    /// Папки, откуда скачивается приложение.
    pub downloads: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Links {
    pub get_key: String,
    pub site: String,
    pub support: String,
    pub privacy: String,
    pub offer: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Localized {
    pub ru: String,
    pub en: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BestLocation {
    /// Часть названия хоста, по которой узнаём «Лучшую локацию».
    #[serde(rename = "match")]
    pub pattern: String,
    pub ru: String,
    pub en: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub id: String,
    /// Регулярное выражение для строки «⬇️ … ⬇️».
    #[serde(rename = "match")]
    pub pattern: String,
    pub ru: String,
    pub en: String,
}

/// Часть секции `from` под своим заголовком.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subsection {
    pub id: String,
    /// id секции из `sections`, из которой уходят серверы.
    pub from: String,
    /// Начало названия сервера. На экране его нет: об этом говорит заголовок.
    #[serde(rename = "match")]
    pub pattern: String,
    pub ru: String,
    pub en: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    pub id: String,
    pub emoji: Vec<String>,
    pub ru: String,
    pub en: String,
}

/// Что идёт напрямую, через VPN и никуда. Для каких серверов — говорят `word` и `marker`,
/// без них профиль подходит всем.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    /// Слово в названии сервера, регистр не важен.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word: Option<String>,
    /// id метки сервера из `markers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    pub direct_sites: Vec<String>,
    pub direct_ip: Vec<String>,
    pub proxy_sites: Vec<String>,
    pub proxy_ip: Vec<String>,
    pub block_sites: Vec<String>,
    pub block_ip: Vec<String>,
    /// Закрыть и сам обмен торрентов, а не только сайты из `geosite:torrent`.
    pub block_torrents: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Probe {
    pub url: String,
    /// Второй сайт проверки туннеля: хватает любого из двух. Серверы сверяем только по `url`.
    pub reserve_url: String,
    pub timeout_sec: u32,
    pub parallel: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config/app.json не разбирается: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("config/app.json: не заполнено обязательное поле {0}")]
    Required(&'static str),
}

impl AppConfig {
    /// Сайты, на которые ходит само приложение: проверка связи и подписка. Через VPN они идут
    /// всегда, что бы человек ни выбрал в «Сайтах».
    pub fn own_hosts(&self) -> Vec<String> {
        let probes = [&self.probe.url, &self.probe.reserve_url];
        let hosts = probes.into_iter().filter_map(|url| {
            let url = url::Url::parse(url).ok()?;
            url.host_str().map(str::to_string)
        });
        hosts
            .chain(self.subscription_hosts.iter().cloned())
            .collect()
    }

    /// Разбирает текст `config/app.json` и проверяет обязательные поля.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let config: Self = serde_json::from_str(text)?;
        if is_todo(&config.application_id) {
            return Err(ConfigError::Required("applicationId"));
        }
        if config.subscription_hosts.is_empty() {
            return Err(ConfigError::Required("subscriptionHosts"));
        }
        Ok(config)
    }

    /// Настройки, вшитые в приложение.
    pub fn bundled() -> Result<Self, ConfigError> {
        #[cfg_attr(not(abs_test_updates), allow(unused_mut))]
        let mut config = Self::parse(APP_JSON)?;
        // Проверка обновлений на своём компьютере: только в тестовой сборке (`build.rs`).
        #[cfg(abs_test_updates)]
        {
            config.updates = serde_json::from_str(env!("ABS_TEST_UPDATES"))?;
        }
        Ok(config)
    }

    /// Пути полей, где стоит `TODO` или пусто, например `links.support`.
    pub fn todo_fields(&self) -> Vec<String> {
        let mut found = Vec::new();
        if let Ok(value) = serde_json::to_value(self) {
            collect_todo(&value, String::new(), &mut found);
        }
        found
    }
}

fn is_todo(value: &str) -> bool {
    let value = value.trim();
    value.is_empty() || value.contains(TODO)
}

fn collect_todo(value: &serde_json::Value, path: String, found: &mut Vec<String>) {
    match value {
        serde_json::Value::String(s) if is_todo(s) => found.push(path),
        serde_json::Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                collect_todo(item, format!("{path}[{i}]"), found);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                let next = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_todo(item, next, found);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_config_parses() {
        let config = AppConfig::bundled().map_err(|e| e.to_string());
        assert!(config.is_ok(), "{config:?}");
    }

    /// Второй сайт — запасной, только если он другой, а подменить ответ по дороге нельзя.
    #[test]
    fn probe_sites_are_different_and_encrypted() {
        let Ok(AppConfig { probe, .. }) = AppConfig::bundled() else {
            panic!("bundled config")
        };
        let host = |url: &str| {
            url.strip_prefix("https://")?
                .split('/')
                .next()
                .map(String::from)
        };
        let (main, reserve) = (host(&probe.url), host(&probe.reserve_url));
        assert!(main.is_some() && reserve.is_some() && main != reserve);
    }

    #[test]
    fn finds_todo_fields() {
        let text = APP_JSON.replace("https://t.me/abs_supportbot", "TODO");
        let Ok(config) = AppConfig::parse(&text) else {
            panic!("config with TODO in links must still parse");
        };
        assert!(config.todo_fields().contains(&"links.support".to_string()));
    }

    #[test]
    fn application_id_is_required() {
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(APP_JSON) else {
            panic!("bundled config is JSON");
        };
        value["applicationId"] = "TODO".into();
        let result = AppConfig::parse(&value.to_string());
        assert!(matches!(
            result,
            Err(ConfigError::Required("applicationId"))
        ));
    }

    #[test]
    fn unknown_field_is_an_error() {
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(APP_JSON) else {
            panic!("bundled config is JSON");
        };
        value["somethingNew"] = 1.into();
        assert!(matches!(
            AppConfig::parse(&value.to_string()),
            Err(ConfigError::Parse(_))
        ));
    }
}
