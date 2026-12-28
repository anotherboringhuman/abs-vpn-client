//! `ABS_TEST_UPDATES` — раздел `updates` из `config/app.json` для проверки обновлений на своём
//! компьютере (`docs/app-json.md`). В настоящем релизе не действует.
//!
//! В настоящий релиз вшивается номер последнего подписанного `app.json` (`config/release.json`):
//! файл старее приложение не примет даже сразу после установки.
//!
//! Настоящий релиз (`ABS_RELEASE=1`) или тестовая сборка: от этого зависят имена службы и канала.

const RELEASE: &str = "../../config/release.json";

/// До первого выпуска файла нет. Есть, но без номера — сборку останавливаем.
fn last_seq() -> u64 {
    let Ok(text) = std::fs::read_to_string(RELEASE) else {
        return 0;
    };
    let digits: String = text
        .split_once("\"seq\":")
        .map(|(_, rest)| {
            rest.trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect()
        })
        .unwrap_or_default();
    match digits.parse() {
        Ok(seq) => seq,
        Err(_) => panic!("config/release.json: нет номера seq"),
    }
}

fn main() {
    println!("cargo:rerun-if-changed={RELEASE}");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ABS_RELEASE");
    println!("cargo:rerun-if-env-changed=ABS_TEST_UPDATES");
    println!("cargo::rustc-check-cfg=cfg(abs_release)");
    println!("cargo::rustc-check-cfg=cfg(abs_test_updates)");
    if std::env::var("ABS_RELEASE").as_deref() == Ok("1") {
        println!("cargo:rustc-cfg=abs_release");
        println!("cargo:rustc-env=ABS_NOTICE_SEQ={}", last_seq());
    } else if let Ok(updates) = std::env::var("ABS_TEST_UPDATES")
        && !updates.trim().is_empty()
    {
        println!("cargo:rustc-cfg=abs_test_updates");
        println!(
            "cargo:rustc-env=ABS_TEST_UPDATES={}",
            updates.replace(['\r', '\n'], " ")
        );
    }
}
