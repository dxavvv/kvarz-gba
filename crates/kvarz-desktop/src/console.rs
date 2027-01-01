//! Windows: `kvarz` is a console program (so that `--help`, `--headless` and logs work in a
//! terminal), but after a double click it should not leave an empty console window. On Windows 11 24H2+
//! the manifest (`build.rs`) takes care of it; here we handle older systems.

/// Marker of a process already started without a console.
#[cfg(windows)]
const MARK: &str = "KVARZ_DETACHED";

/// If the console belongs only to us (started from Explorer), runs the program again without it
/// and returns `true`: the current process should then end, and the system closes its window.
///
/// We deliberately do not use `FreeConsole`: the released stdout/stderr handles could be assigned
/// to another file, e.g. a game save, and messages would end up in it.
#[cfg(windows)]
pub fn relaunch_without_console() -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use win32console::console::WinConsole;

    const DETACHED_PROCESS: u32 = 0x0000_0008;

    if std::env::var_os(MARK).is_some() {
        return false;
    }
    // The library returns a list padded with zeros, so we count only the real identifiers.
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
