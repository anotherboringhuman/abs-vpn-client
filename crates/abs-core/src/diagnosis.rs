//! Разбор сбоя: что проходит через VPN, а что нет, и на что это похоже.
//!
//! Служба не смогла подключиться или заметила, что Windows не получает адреса сайтов, и пробует
//! несколько разных запросов через туннель. Здесь из их ответов получается вывод для отчёта
//! в поддержку. Адресов и имён в нём нет.

/// Чем кончился один запрос: `Err` — почему не прошёл, без адресов.
pub type Outcome = Result<(), String>;

/// Так начинается строка журнала с выводом: по ней его находит отчёт.
pub const MARK: &str = "разбор: ";
/// Сертификат сайта выписал не тот, кому положено: соединение вскрывает программа на компьютере.
pub const FOREIGN: &str = "чужой сертификат";

/// Ответы на запросы через туннель. `None` — не спрашивали.
#[derive(Debug, Clone, Default)]
pub struct Findings {
    /// Адрес сайта проверки у раздела `dns`.
    pub dns: Option<Outcome>,
    /// То же той дорогой, которой спрашивает Windows, если она другая.
    pub windows: Option<Outcome>,
    /// Сайт проверки, HTTPS.
    pub site: Option<Outcome>,
    /// Второй сайт проверки, HTTPS.
    pub reserve: Option<Outcome>,
    /// Первый сайт без шифрования.
    pub plain: Option<Outcome>,
    /// Другой сайт, HTTPS, по адресу: DNS ему не нужен.
    pub other: Option<Outcome>,
}

fn passed(one: &Option<Outcome>) -> bool {
    matches!(one, Some(Ok(())))
}

fn failed(one: &Option<Outcome>) -> bool {
    matches!(one, Some(Err(_)))
}

impl Findings {
    /// На что это похоже. Это догадка по признакам, поэтому «похоже», а не «точно».
    pub fn verdict(&self) -> &'static str {
        let foreign = [&self.site, &self.reserve, &self.other]
            .into_iter()
            .any(|one| matches!(one, Some(Err(why)) if why.contains(FOREIGN)));
        if foreign {
            return "зашифрованные соединения вскрывает программа на компьютере, похоже на антивирус";
        }
        let sites = passed(&self.site) || passed(&self.reserve);
        let any = sites
            || [&self.dns, &self.plain, &self.other]
                .into_iter()
                .any(passed);
        if !any {
            return "через VPN не проходит ничего, похоже, не отвечает сервер или его закрывает сеть";
        }
        if failed(&self.windows) {
            return "VPN работает, но Windows не получает адреса сайтов, похоже, мешает другая программа";
        }
        match (sites, passed(&self.other)) {
            (true, true) => {
                "сейчас через VPN сайты открываются, похоже, сервер отвечал слишком долго"
            }
            (false, true) => "VPN работает, не открываются только сайты проверки",
            (true, false) => "сайт проверки открывается, другой сайт — нет",
            (false, false) if passed(&self.plain) => {
                "обрываются только зашифрованные соединения, похоже, мешает другая программа"
            }
            (false, false) => "DNS через VPN отвечает, а соединения с сайтами не проходят",
        }
    }

    /// Все ответы по порядку: «DNS да; сайт проверки: TLS: соединение закрыто».
    pub fn details(&self) -> String {
        [
            ("DNS", &self.dns),
            ("DNS для Windows", &self.windows),
            ("сайт проверки", &self.site),
            ("второй сайт проверки", &self.reserve),
            ("первый без шифрования", &self.plain),
            ("другой сайт", &self.other),
        ]
        .into_iter()
        .filter_map(|(name, one)| match one.as_ref()? {
            Ok(()) => Some(format!("{name} — да")),
            Err(why) => Some(format!("{name} — нет ({why})")),
        })
        .collect::<Vec<_>>()
        .join("; ")
    }
}

/// Последний вывод из журнала службы (`секунды текст`) и его время. После удачного подключения
/// прежний вывод уже ни о чём не говорит.
pub fn last(log: &str) -> Option<(u64, &str)> {
    let mut found = None;
    for line in log.lines() {
        let Some((secs, text)) = line.split_once(' ') else {
            continue;
        };
        if text.starts_with("подключено: ") {
            found = None;
        } else if let (Some(verdict), Ok(secs)) = (text.strip_prefix(MARK), secs.parse()) {
            found = Some((secs, verdict));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> Option<Outcome> {
        Some(Ok(()))
    }

    fn no(why: &str) -> Option<Outcome> {
        Some(Err(why.into()))
    }

    #[test]
    fn silence_is_about_the_server() {
        let all = Findings {
            dns: no("нет ответа"),
            windows: no("нет ответа"),
            other: no("нет ответа"),
            ..Findings::default()
        };
        assert!(all.verdict().contains("не проходит ничего"));
        assert!(Findings::default().verdict().contains("не проходит ничего"));
    }

    /// Отчёт 29.12.2026: «Защищено», а сайты по именам не открываются.
    #[test]
    fn windows_without_addresses_is_noticed() {
        let found = Findings {
            dns: ok(),
            windows: no("нет ответа"),
            site: ok(),
            reserve: ok(),
            plain: ok(),
            other: ok(),
        };
        assert!(found.verdict().contains("Windows не получает адреса"));
        assert!(
            found
                .details()
                .contains("DNS — да; DNS для Windows — нет (нет ответа)")
        );
    }

    /// Отчёт 28.12.2026: DNS через VPN отвечал, а запрос к сайту проверки обрывался 30 раз подряд.
    #[test]
    fn broken_connections_are_told_apart() {
        let found = |plain, other| Findings {
            dns: ok(),
            windows: ok(),
            site: no("TLS: соединение закрыто"),
            reserve: no("TLS: соединение закрыто"),
            plain,
            other,
        };
        let cut = no("TLS: соединение закрыто");
        assert!(
            found(ok(), cut.clone())
                .verdict()
                .contains("только зашифрованные")
        );
        assert!(
            found(cut.clone(), ok())
                .verdict()
                .contains("только сайты проверки")
        );
        // Второго сайта хватает: один закрытый сайт — ещё не сбой.
        let reserve = Findings {
            reserve: ok(),
            ..found(cut.clone(), ok())
        };
        assert!(reserve.verdict().contains("слишком долго"));
        assert!(
            found(cut.clone(), cut)
                .verdict()
                .contains("DNS через VPN отвечает")
        );
        let foreign = found(ok(), no(&format!("TLS: {FOREIGN}")));
        assert!(foreign.verdict().contains("антивирус"));
    }

    #[test]
    fn the_report_takes_the_latest_verdict() {
        let log = "100 разбор: старое\n200 подключено: сервер s1\n";
        assert_eq!(last(log), None);
        let log = format!("{log}300 разбор: новое\nбез времени\n400 отключено\n");
        assert_eq!(last(&log), Some((300, "новое")));
        assert_eq!(last(""), None);
    }
}
