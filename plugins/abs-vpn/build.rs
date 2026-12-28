// Команд у плагина пока нет: они появятся на этапах 4 и 5.
const COMMANDS: &[&str] = &[];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .build();
}
