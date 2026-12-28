//! Служба Windows ABS VPN. Вся логика — в библиотеке `abs_service`.

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    {
        abs_service::service::main()
    }
    #[cfg(not(windows))]
    {
        eprintln!("abs-service работает только в Windows");
        ExitCode::FAILURE
    }
}
