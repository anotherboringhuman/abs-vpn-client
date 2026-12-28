//! Тексты для того, что рисует не интерфейс, а система: трей и уведомление.
//! Берутся из тех же `src/locales/*.json`, что и тексты экранов.

use std::sync::OnceLock;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ru,
    En,
}

impl Lang {
    /// Язык системы двумя буквами → язык приложения. Не русский и не английский — русский.
    pub fn from_system(code: &str) -> Self {
        if code.eq_ignore_ascii_case("en") {
            Self::En
        } else {
            Self::Ru
        }
    }
}

fn messages(lang: Lang) -> &'static Value {
    static RU: OnceLock<Value> = OnceLock::new();
    static EN: OnceLock<Value> = OnceLock::new();
    let (cell, text) = match lang {
        Lang::Ru => (&RU, include_str!("../../src/locales/ru.json")),
        Lang::En => (&EN, include_str!("../../src/locales/en.json")),
    };
    cell.get_or_init(|| serde_json::from_str(text).unwrap_or(Value::Null))
}

/// Текст по ключу вида `tray.open`. Нет такого ключа — сам ключ.
pub fn text(lang: Lang, key: &str) -> String {
    key.split('.')
        .try_fold(messages(lang), |node, part| node.get(part))
        .and_then(Value::as_str)
        .unwrap_or(key)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_texts_exist_in_both_languages() {
        for key in [
            "tray.open",
            "tray.connect",
            "tray.disconnect",
            "tray.quit",
            "tray.on",
            "tray.connecting",
            "tray.off",
            "tray.hintTitle",
            "tray.hintText",
            "tray.blockedText",
            "tray.portalText",
            "home.action.unblock",
            "android.channel",
            "android.except",
            "android.only",
            "apps.add.dialog",
            "apps.add.files",
        ] {
            for lang in [Lang::Ru, Lang::En] {
                let value = text(lang, key);
                assert!(value != key && !value.is_empty(), "{key} {lang:?}");
            }
        }
        assert!(text(Lang::Ru, "tray.on").contains("{server}"));
        assert_eq!(text(Lang::En, "no.such.key"), "no.such.key");
        assert_eq!(Lang::from_system("EN"), Lang::En);
        assert_eq!(Lang::from_system("de"), Lang::Ru);
    }
}
