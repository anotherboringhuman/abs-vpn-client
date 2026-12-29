//! Отчёт для поддержки: сведения о приложении и последние события из журналов.
//!
//! Человек вставляет его в чат, поэтому отчёт помещается в одно сообщение Telegram, а каждое
//! значение и каждая строка журнала ещё раз проходят `Redactor`: журналы уже чистые, но отчёт
//! уходит чужим людям, и лишняя проверка дешевле утёкшего ключа.

use crate::key::Redactor;

/// Предел Telegram — 4096 знаков. Запас — на то, что человек допишет сам.
pub const LIMIT: usize = 3800;
/// Длиннее строки журнала не бывают полезны, а место занимают.
const LINE: usize = 220;

/// Кусок журнала: `name` ставится перед каждой строкой (пусто — без пометки).
/// Строка начинается со времени: `2026-12-16 10:04:05` или секунды с 1970 года.
#[derive(Debug, Clone, Copy)]
pub struct Log<'a> {
    pub name: &'a str,
    pub text: &'a str,
}

/// `2026-12-16 10:04:05` UTC, без зависимостей.
pub fn utc(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    // Алгоритм Говарда Хиннанта «civil_from_days».
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Время и текст строки. Время отделяем до очистки: `10:04:05` похоже на адрес IPv6.
fn split(line: &str) -> Option<(String, &str)> {
    let (first, rest) = line.split_once(' ')?;
    if let Ok(secs) = first.parse::<u64>() {
        return Some((utc(secs), rest));
    }
    let (clock, text) = rest.split_once(' ')?;
    let digits = |s: &str, sep: char| s.chars().all(|c| c.is_ascii_digit() || c == sep);
    (first.len() == 10 && clock.len() == 8 && digits(first, '-') && digits(clock, ':'))
        .then(|| (format!("{first} {clock}"), text))
}

fn short(text: &str) -> String {
    if text.chars().count() <= LINE {
        return text.to_string();
    }
    text.chars().take(LINE - 1).chain(['…']).collect()
}

/// Приложение и служба пишут об одном и том же каждая в свой журнал: «подключение: сервер …».
/// Второй раз подряд это только занимает место.
fn once(events: &mut Vec<(String, String)>) {
    // После времени: пометка журнала, если она есть, и текст.
    let parts = |line: &str| -> (bool, String) {
        let text = line.get(15..).unwrap_or(line);
        match text.strip_prefix('[').and_then(|t| t.split_once("] ")) {
            Some((_, text)) => (true, text.to_string()),
            None => (false, text.to_string()),
        }
    };
    events.dedup_by(|new, old| {
        let ((new_mark, new), (old_mark, old)) = (parts(&new.1), parts(&old.1));
        new_mark != old_mark && new == old
    });
}

/// Сначала сведения (`Название: значение`), потом события обоих журналов по времени.
/// Не помещаются все — остаются последние.
pub fn build(redactor: &Redactor, facts: &[(&str, String)], logs: &[Log<'_>]) -> String {
    let mut out = String::new();
    for (name, value) in facts {
        let value = short(&redactor.clean(&value.replace(['\n', '\r'], " ")));
        if name.is_empty() {
            out.push_str(&value);
        } else {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(&value);
        }
        out.push('\n');
    }

    let mut events: Vec<(String, String)> = logs
        .iter()
        .flat_map(|log| {
            log.text.lines().filter_map(|line| {
                let (time, text) = split(line)?;
                let text = short(&redactor.clean(text));
                let mark = if log.name.is_empty() {
                    String::new()
                } else {
                    format!("[{}] ", log.name)
                };
                // Год человеку в поддержке не нужен, а место занимает.
                let line = format!("{} {mark}{text}", time.get(5..).unwrap_or(&time));
                Some((time, line))
            })
        })
        .collect();
    events.sort_by(|a, b| a.0.cmp(&b.0));
    once(&mut events);

    let mut left = LIMIT.saturating_sub(out.chars().count() + 1);
    let mut from = events.len();
    while from > 0 {
        let size = events[from - 1].1.chars().count() + 1;
        if size > left {
            break;
        }
        left -= size;
        from -= 1;
    }
    if from < events.len() {
        out.push('\n');
        for (_, line) in &events[from..] {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor() -> Redactor {
        let Ok(r) = Redactor::new() else {
            panic!("regexes compile")
        };
        r
    }

    #[test]
    fn events_of_both_logs_go_by_time() {
        let app = Log {
            name: "",
            text: "2026-12-23 10:04:05 подключение: сервер s01\n2026-12-23 10:04:09 отключение\n",
        };
        // 1798020247 — 2026-12-23 10:04:07.
        let service = Log {
            name: "служба",
            text: "1798020247 ядро запущено\nпродолжение без времени\n",
        };
        let text = build(
            &redactor(),
            &[("", "ABS VPN 0.9.0".into()), ("VPN", "включён".into())],
            &[service, app],
        );
        assert_eq!(
            text,
            "ABS VPN 0.9.0\nVPN: включён\n\n\
             12-23 10:04:05 подключение: сервер s01\n\
             12-23 10:04:07 [служба] ядро запущено\n\
             12-23 10:04:09 отключение\n"
        );
    }

    #[test]
    fn the_same_event_from_both_logs_is_told_once() {
        let app = Log {
            name: "",
            text: "2026-12-23 10:04:05 подключение: сервер s1\n2026-12-23 10:04:06 подключение: сервер s1\n",
        };
        // 1798020245 — 2026-12-23 10:04:05.
        let service = Log {
            name: "служба",
            text: "1798020245 подключение: сервер s1\n1798020246 подключение: сервер s1\n1798020247 отключено\n",
        };
        let text = build(&redactor(), &[], &[app, service]);
        assert_eq!(
            text,
            "\n12-23 10:04:05 подключение: сервер s1\n\
             12-23 10:04:06 подключение: сервер s1\n\
             12-23 10:04:07 [служба] отключено\n"
        );
    }

    #[test]
    fn nothing_secret_gets_into_the_report() {
        let secrets = [
            "https://page2.example.com/7Kp2xQ9mLr4Wd1Ze8a8f3",
            "vless://00000000-0000-4000-8000-000000000001@s1.example.com:443",
            "00000000-0000-4000-8000-000000000001",
            "192.0.2.7",
            "2001:db8:c17:1234::2",
            "de1.example.com",
            "Z84J2IelR9ch3k8VtlVhhs5ycBUlXA7wHBWcBrjqnAw",
        ];
        for secret in secrets {
            let app = format!("2026-12-23 10:04:05 ошибка {secret} конец\n");
            let service = format!("1798020247 dial tcp [{secret}]:443: refused\n");
            let text = build(
                &redactor(),
                &[("Локация", format!("Германия {secret}"))],
                &[
                    Log {
                        name: "",
                        text: &app,
                    },
                    Log {
                        name: "служба",
                        text: &service,
                    },
                ],
            );
            for part in [secret, "example", "7Kp2", "0000-4000", "db8", "Z84J2"] {
                assert!(!text.contains(part), "{part}: {text}");
            }
            assert!(text.contains("12-23 10:04:05 ошибка"), "{text}");
        }
    }

    #[test]
    fn long_log_keeps_the_latest_and_fits_one_message() {
        let mut log = String::new();
        for i in 0..2000 {
            log.push_str(&format!("{} событие {i}\n", 1_798_020_000 + i));
        }
        log.push_str(&format!("1798030000 {}\n", "очень длинно ".repeat(80)));
        let text = build(
            &redactor(),
            &[("VPN", "выключен".into())],
            &[Log {
                name: "",
                text: &log,
            }],
        );
        assert!(text.chars().count() <= LIMIT, "{}", text.chars().count());
        assert!(text.contains("событие 1999\n"));
        assert!(!text.contains("событие 1\n"));
        assert!(text.trim_end().ends_with('…'));
    }

    #[test]
    fn time_without_seconds_survives_cleaning() {
        let text = build(
            &redactor(),
            &[("Время", "2026-12-23 10:04".to_string())],
            &[],
        );
        assert_eq!(text, "Время: 2026-12-23 10:04\n");
    }

    #[test]
    fn time_is_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(1_709_210_096), "2024-02-29 12:34:56");
    }
}
