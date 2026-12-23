//! Windows: `kvarz` jest programem konsolowym (żeby `--help`, `--headless` i logi działały w
//! terminalu), ale po dwukliku nie powinien zostawiać pustego okna konsoli. Windows 11 24H2+
//! załatwia to manifest (`build.rs`); tu obsługujemy starsze systemy.

/// Znacznik procesu uruchomionego już bez konsoli.
#[cfg(windows)]
const MARK: &str = "KVARZ_DETACHED";

/// Jeśli konsola należy tylko do nas (start z Eksploratora), uruchamia program drugi raz bez niej
/// i zwraca `true` – bieżący proces ma się wtedy zakończyć, a system zamknie jego okno.
///
/// Celowo nie używamy `FreeConsole`: zwolnione uchwyty stdout/stderr mogłyby zostać przydzielone
/// innemu plikowi, np. zapisowi gry, i komunikaty trafiałyby do niego.
#[cfg(windows)]
pub fn relaunch_without_console() -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use win32console::console::WinConsole;

    const DETACHED_PROCESS: u32 = 0x0000_0008;

    if std::env::var_os(MARK).is_some() {
        return false;
    }
    // Biblioteka zwraca listę dopełnioną zerami, więc liczymy tylko prawdziwe identyfikatory.
    let private = WinConsole::get_process_list()
        .is_ok_and(|ids| ids.iter().filter(|&&id| id != 0).count() == 1);
    if !private {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(MARK, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .is_ok()
}

#[cfg(not(windows))]
pub fn relaunch_without_console() -> bool {
    false
}
