//! The Allow popup for commands the safety gate wants confirmed, and
//! bringing a window to the front.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, keybd_event};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
};

pub fn bring_to_front(window: HWND) {
    // SAFETY: plain window-manager calls; a dead handle makes them fail.
    unsafe {
        let front = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let me = GetCurrentThreadId();
        let attached = front != me && AttachThreadInput(me, front, true).as_bool();
        let _ = BringWindowToTop(window);
        let _ = SetForegroundWindow(window);
        if attached {
            let _ = AttachThreadInput(me, front, false);
        }
    }
}

/// Windows may refuse the first tries while the popup closes. A tagged Alt
/// tap earns the right to set the foreground window.
pub fn give_back(window: HWND) {
    for _ in 0..15 {
        // SAFETY: a plain query.
        if unsafe { GetForegroundWindow() } == window {
            return;
        }
        bring_to_front(window);
        std::thread::sleep(std::time::Duration::from_millis(120));
        let tag = freefall_client_core::safety::EVENT_TAG as usize;
        // SAFETY: a down and up of Alt, tagged as our own input.
        unsafe {
            if GetForegroundWindow() == window {
                return;
            }
            keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(0), tag);
            let _ = SetForegroundWindow(window);
            keybd_event(0x12, 0, KEYEVENTF_KEYUP, tag);
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

/// Set by "Allow all". One client process runs one task, so it ends with the task.
static ALLOW_ALL: AtomicBool = AtomicBool::new(false);

/// Where the settings live. `FREEFALL_SETTINGS` overrides it (tests).
pub fn settings_path() -> PathBuf {
    match std::env::var_os("FREEFALL_SETTINGS") {
        Some(p) => p.into(),
        None => PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
            .join(".freefall")
            .join("ui.txt"),
    }
}

pub fn setting(key: &str, default: &str) -> String {
    let text = std::fs::read_to_string(settings_path()).unwrap_or_default();
    text.trim_start_matches('\u{feff}')
        .lines()
        .find_map(|l| {
            l.split_once('=')
                .filter(|(k, _)| k.trim() == key)
                .map(|(_, v)| v.trim().to_string())
        })
        .unwrap_or_else(|| default.to_string())
}

/// Run one of Freefall's own windows (`ui.ps1`) and return its exit code.
fn window(mode: &str, summary: &str) -> Option<i32> {
    use std::os::windows::process::CommandExt;
    let script = std::env::temp_dir().join(format!("freefall-ui-{}.ps1", std::process::id()));
    std::fs::write(&script, include_str!("ui.ps1")).ok()?;
    let mut c = std::process::Command::new("powershell");
    c.args(["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .args(["-Mode", mode, "-File"])
        .arg(settings_path())
        .env("FREEFALL_ASK", summary)
        .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    if let Ok(click) = std::env::var("FREEFALL_TEST_CLICK") {
        c.args(["-Click", &click]);
    }
    let code = c.status().ok().and_then(|s| s.code());
    let _ = std::fs::remove_file(&script);
    code
}

pub fn settings_window() -> i32 {
    window("settings", "").unwrap_or(1)
}

/// Ask on its own thread: Allow, Allow all (for the rest of this task) or No.
/// Nothing is asked while the `allow_all` setting is on (the default).
pub fn ask(summary: String) -> Receiver<bool> {
    let (tx, rx) = channel();
    if ALLOW_ALL.load(Ordering::Relaxed) || setting("allow_all", "true") == "true" {
        let _ = tx.send(true);
        return rx;
    }
    std::thread::spawn(move || {
        let summary: String = summary.chars().take(400).collect();
        let code = window("ask", &summary);
        if code == Some(11) {
            ALLOW_ALL.store(true, Ordering::Relaxed);
        }
        let _ = tx.send(matches!(code, Some(10 | 11)));
    });
    rx
}
