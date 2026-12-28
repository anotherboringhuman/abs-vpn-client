//! Контрольные суммы ядра и геобаз вшиваются в службу при сборке: перед запуском она
//! сверяет с ними файлы на диске. Файлы качает `node scripts/fetch.mjs`.

use std::path::Path;

use sha2::{Digest, Sha256};

fn main() {
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    println!(
        "cargo:rerun-if-changed={}",
        core.join("versions.json").display()
    );
    for (name, file) in [
        ("XRAY", "bin/windows/xray.exe"),
        ("WINTUN", "bin/windows/wintun.dll"),
        ("GEOIP", "geo/geoip.dat"),
        ("GEOSITE", "geo/geosite.dat"),
    ] {
        let path = core.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        // Нет файла — пустая сумма: служба соберётся (линтер, тесты), но ядро не запустит.
        let hash = std::fs::read(&path)
            .map(|bytes| {
                Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            })
            .unwrap_or_default();
        if hash.is_empty() {
            println!("cargo:warning=нет core/{file}: сначала node scripts/fetch.mjs");
        }
        println!("cargo:rustc-env=ABS_SHA_{name}={hash}");
    }
    let version = std::fs::read_to_string(core.join("versions.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|v| v["xray"]["version"].as_str().map(str::to_string))
        .unwrap_or_default();
    println!("cargo:rustc-env=ABS_XRAY_VERSION={version}");
}
