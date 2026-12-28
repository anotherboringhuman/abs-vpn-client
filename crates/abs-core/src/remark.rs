//! Название из подписки (`remarks`): заголовок секции или сервер с флагом и метками.
//! Правила — `docs/subscription.md`, «Название сервера»; эталон — `parseRemark` в `scripts/sub.mjs`.

use regex::Regex;

use crate::config::AppConfig;

/// Вариационный селектор U+FE0F: в одних названиях он есть, в других нет.
const VS16: char = '\u{FE0F}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remark {
    /// Строка «⬇️ … ⬇️»: заголовок секции, не сервер.
    Section {
        title: String,
    },
    Server(ServerName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerName {
    /// ISO-код страны в нижнем регистре, из флага-эмодзи.
    pub country: Option<String>,
    /// Название без флага, меток и хвоста `^~2~^`.
    pub title: String,
    /// id меток из `config/app.json → markers`, по порядку конфига.
    pub markers: Vec<String>,
    /// Эмодзи, которых нет среди меток: убраны из названия.
    pub unknown: Vec<String>,
}

/// Регулярные выражения для названий. Собираются один раз на подписку.
#[derive(Debug)]
pub struct RemarkParser {
    duplicate_tail: Regex,
    header: Regex,
    flag: Regex,
    pictographic: Regex,
    spaces: Regex,
    /// Эмодзи меток без U+FE0F и id метки.
    markers: Vec<(String, String)>,
}

impl RemarkParser {
    pub fn new(config: &AppConfig) -> Result<Self, regex::Error> {
        let markers = config
            .markers
            .iter()
            .flat_map(|m| {
                m.emoji
                    .iter()
                    .map(|e| (e.replace(VS16, ""), m.id.clone()))
                    .filter(|(e, _)| !e.is_empty())
            })
            .collect();
        Ok(Self {
            duplicate_tail: Regex::new(r"\s*\^~\d+~\^$")?,
            header: Regex::new(r"^⬇\s*(.+?)\s*⬇$")?,
            flag: Regex::new(r"[\x{1F1E6}-\x{1F1FF}]{2}")?,
            pictographic: Regex::new(
                r"\p{Extended_Pictographic}(?:\x{200D}\p{Extended_Pictographic})*",
            )?,
            spaces: Regex::new(r"\s+")?,
            markers,
        })
    }

    pub fn parse(&self, remark: &str) -> Remark {
        let raw = self.duplicate_tail.replace(remark, "");
        let plain: String = raw.trim().chars().filter(|c| *c != VS16).collect();
        if let Some(title) = self.header.captures(&plain).and_then(|c| c.get(1)) {
            return Remark::Section {
                title: title.as_str().to_string(),
            };
        }

        let mut rest = plain;
        let mut country = None;
        if let Some(found) = self.flag.find(&rest) {
            let code: String = found
                .as_str()
                .chars()
                .filter_map(|c| char::from_u32(u32::from(c) - 0x1F1E6 + u32::from('a')))
                .collect();
            let range = found.range();
            rest.replace_range(range, "");
            country = Some(code);
        }

        let mut markers: Vec<String> = Vec::new();
        for (emoji, id) in &self.markers {
            if rest.contains(emoji.as_str()) {
                if !markers.contains(id) {
                    markers.push(id.clone());
                }
                rest = rest.replace(emoji.as_str(), "");
            }
        }

        let unknown: Vec<String> = self
            .pictographic
            .find_iter(&rest)
            .map(|m| m.as_str().to_string())
            .collect();
        let rest = self.pictographic.replace_all(&rest, "");
        let title = self.spaces.replace_all(&rest, " ").trim().to_string();

        Remark::Server(ServerName {
            country,
            title,
            markers,
            unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parser() -> RemarkParser {
        let Ok(config) = AppConfig::bundled() else {
            panic!("bundled config");
        };
        let Ok(parser) = RemarkParser::new(&config) else {
            panic!("regexes compile");
        };
        parser
    }

    fn server(remark: &str) -> ServerName {
        match parser().parse(remark) {
            Remark::Server(s) => s,
            Remark::Section { title } => panic!("{remark} parsed as section {title}"),
        }
    }

    #[test]
    fn flag_title_and_gemini() {
        let s = server("🇩🇪 Германия LTE ⭐️");
        assert_eq!(s.country.as_deref(), Some("de"));
        assert_eq!(s.title, "Германия LTE");
        assert_eq!(s.markers, vec!["gemini"]);
        assert!(s.unknown.is_empty());
    }

    #[test]
    fn marker_without_variation_selector() {
        let s = server("🇳🇱 Нидерланды ⭐🏴‍☠");
        assert_eq!(s.markers, vec!["gemini", "torrent"]);
        assert_eq!(s.title, "Нидерланды");
    }

    #[test]
    fn duplicate_tail_is_removed() {
        let s = server("🇵🇱 Польша 🏴‍☠️ ^~2~^");
        assert_eq!(s.title, "Польша");
        assert_eq!(s.markers, vec!["torrent"]);
    }

    #[test]
    fn unknown_marker_is_dropped() {
        let s = server("🇰🇿 Казахстан 🧪");
        assert_eq!(s.title, "Казахстан");
        assert_eq!(s.unknown, vec!["🧪"]);
    }

    #[test]
    fn section_headers() {
        let p = parser();
        assert_eq!(
            p.parse("⬇️ Для моб. интернета ⬇️"),
            Remark::Section {
                title: "Для моб. интернета".into()
            }
        );
        assert_eq!(
            p.parse("⬇ Быстрые локации ⬇"),
            Remark::Section {
                title: "Быстрые локации".into()
            }
        );
        // Стрелка только с одной стороны — это не заголовок.
        assert!(matches!(p.parse("⬇️ Германия"), Remark::Server(_)));
    }

    #[test]
    fn name_without_flag() {
        let s = server("Сервер для тестов");
        assert_eq!(s.country, None);
        assert_eq!(s.title, "Сервер для тестов");
    }
}
