//! Проверка `config/app.json` при сборке.
//!
//! - `applicationId` обязателен всегда и совпадает с `identifier` в `tauri.conf.json`.
//! - Остальные `TODO`: в тестовой сборке — предупреждение, в настоящем релизе (`ABS_RELEASE=1`) — ошибка.

use abs_core::AppConfig;

fn main() {
    println!("cargo:rerun-if-changed=../config/app.json");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-env-changed=ABS_RELEASE");

    let config = match AppConfig::bundled() {
        Ok(config) => config,
        Err(e) => fail(&e.to_string()),
    };

    let tauri_conf: serde_json::Value = match std::fs::read_to_string("tauri.conf.json")
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(v) => v,
        Err(e) => fail(&format!("tauri.conf.json: {e}")),
    };
    if tauri_conf["identifier"].as_str() != Some(config.application_id.as_str()) {
        fail(
            "identifier в src-tauri/tauri.conf.json должен совпадать с applicationId в config/app.json",
        );
    }

    let todo = config.todo_fields();
    if !todo.is_empty() {
        let list = todo.join(", ");
        if std::env::var("ABS_RELEASE").as_deref() == Ok("1") {
            fail(&format!(
                "config/app.json: не заполнены поля {list}. Настоящий релиз с TODO не собирается."
            ));
        }
        println!("cargo:warning=config/app.json: не заполнены поля {list} (тестовой сборке можно)");
    }

    tauri_build::build();
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}
