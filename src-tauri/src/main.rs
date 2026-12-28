// На Windows в релизе не открывать консольное окно рядом с приложением.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    abs_vpn_lib::run();
}
