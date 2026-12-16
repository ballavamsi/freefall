//! Freefall client for Windows.
//!
//! The session, protocol, safety and privacy rules come from
//! `freefall-client-core`. This crate adds the Windows backends:
//!
//! - capture: Windows.Graphics.Capture. Full screen (the default): one
//!   monitor item. Private mode (opt-in): one item per top-level window of
//!   the bound process (pid plus creation time), composited on black; no
//!   window, no frame ([`frame`], [`winlist`], `win::capture`).
//! - accessibility: UI Automation, one cache request on the target's own
//!   windows; password fields are never read ([`uia`], `win::ax`).
//! - input: UIA patterns (Invoke, Toggle, Select, Value, SetFocus) for
//!   element lines and posted window messages for raw lines in background
//!   mode, never moving the pointer ([`background`]); SendInput tagged with
//!   EVENT_TAG only in drive mode, refused while a modifier is held ([`keys`]).
//! - user monitor: low-level keyboard and mouse hooks; Esc twice stops
//!   everything, user input takes over ([`hooks`], `win::monitor`).
//!
//! Everything that decides something is OS-neutral and tested on any OS.
//! The `win` module only calls the Windows APIs and is compiled on Windows
//! (checked from a Mac with `make check-windows`).

pub mod background;
pub mod frame;
pub mod hooks;
pub mod keys;
pub mod uia;
pub mod winlist;

#[cfg(windows)]
pub mod win;

use freefall_client_core::fakes;
use freefall_client_core::runner::{self, Args, FAKE_TARGET, RunHooks};

pub const CLIENT_NAME: &str = "freefall-windows/0.1";

/// Shown before the first frame: what is shared, with whom, and how to stop.
pub fn disclosure(a: &Args) -> String {
    let what = match &a.private {
        Some(name) => format!("only the windows of {name} (Private mode)"),
        None => "your full screen (display 1)".into(),
    };
    let drive = if a.mode == freefall_client_core::protocol::Mode::Drive {
        "DRIVE MODE: Freefall will move your real mouse and type on your keyboard, only on the app above. \
         Do not touch the mouse or keyboard while it works (that takes over and stops it). "
    } else {
        ""
    };
    format!(
        "Freefall is sharing {what} with the brain at {} until this run ends. {drive}\
         Windows draws a yellow border around what is shared. Press Esc twice to stop everything. \
         Esc twice may not reach Freefall while a window running as administrator has focus; \
         click another window first, or close this terminal to stop.",
        a.brain
    )
}

/// The binary: `--fake` runs the fake backends on any OS; otherwise the real
/// Windows backends (Windows only).
/// `--indicator`: keep "Freefall is active" on screen for as long as a brain
/// is listening on the default port, then exit. Shares nothing and posts
/// nothing. `--visible` lets screenshots include it (for checking it).
#[cfg(windows)]
fn indicator(visible: bool) -> i32 {
    let listening = || std::net::TcpListener::bind(("127.0.0.1", 8765)).is_err();
    if !listening() {
        eprintln!("error: no Freefall brain is listening on 127.0.0.1:8765");
        return 1;
    }
    let _overlay = match win::overlay::WinOverlay::with_capture(visible) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    win::overlay::show_badge();
    let mut misses = 0;
    while misses < 3 {
        std::thread::sleep(std::time::Duration::from_secs(2));
        misses = if listening() { 0 } else { misses + 1 };
    }
    0
}

pub fn main() -> i32 {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().is_some_and(|a| a == "--indicator") {
            return indicator(args.iter().any(|a| a == "--visible"));
        }
        if args.first().is_some_and(|a| a == "--settings") {
            return win::ask::settings_window();
        }
        if args.first().is_some_and(|a| a == "--volume") {
            let what = args.get(1).map_or("", String::as_str);
            let times = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(1);
            return match win::launch::volume(what, times) {
                Ok(()) => {
                    println!("volume {what} x{times}");
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            };
        }
        if args.first().is_some_and(|a| a == "--run") {
            let text = args[1..].join(" ");
            return match win::launch::run(&text) {
                Ok(()) => {
                    println!("ran {text}");
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            };
        }
        if args.first().is_some_and(|a| a == "--open") {
            let name = args[1..].join(" ");
            return match win::launch::open_app(&name) {
                Ok(()) => {
                    println!("opened {name}");
                    0
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            };
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match runner::parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let print = |line: String| println!("{line}");
    let result = if a.fake {
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        runner::run_with_output(CLIENT_NAME, &a, backends, RunHooks::fake(), print)
    } else {
        eprintln!("{}", disclosure(&a));
        real(&a, print)
    };
    runner::exit_code(result)
}

#[cfg(windows)]
fn real(a: &Args, output: impl FnMut(String)) -> Result<(), String> {
    win::init()?;
    // `--private a,b`: start in the first app; `open "b"` switches.
    let target = a
        .private
        .as_deref()
        .map(|names| win::find_target(names.split(',').next().unwrap_or(names).trim()))
        .transpose()?;
    let backends = win::backends(target, a.mode == freefall_client_core::protocol::Mode::Background)?;
    let monitor = win::monitor::Monitor::start()?;
    let hooks = RunHooks {
        // Unused without --private (full screen binds nothing).
        target: target.unwrap_or(FAKE_TARGET),
        // The session owns the monitor; the hooks come off when it ends.
        user_events: Box::new(move || monitor.drain()),
        asker: (a.mode == freefall_client_core::protocol::Mode::Drive).then_some(win::ask::ask),
    };
    win::status::set("Thinking...");
    let result = runner::run_with_output(CLIENT_NAME, a, backends, hooks, output);
    win::status::set(if result.is_ok() { "Done" } else { "Stopped" });
    result
}

#[cfg(not(windows))]
fn real(_: &Args, _: impl FnMut(String)) -> Result<(), String> {
    let _ = RunHooks {
        target: FAKE_TARGET,
        user_events: Box::new(Vec::new),
        asker: None,
    };
    Err("the real Windows backends run on Windows only; use --fake here".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disclosure_names_what_is_shared() {
        let full = runner::parse_args(&["--fake".to_string()]).unwrap();
        assert!(disclosure(&full).contains("full screen"));
        assert!(disclosure(&full).contains("Esc twice"));
        assert!(
            disclosure(&full).contains("running as administrator has focus"),
            "the hooks' known gap is said"
        );
        let private = runner::parse_args(&["--private".to_string(), "notepad".to_string()]).unwrap();
        assert!(disclosure(&private).contains("only the windows of notepad"));
    }

    #[test]
    fn real_backends_say_where_they_run() {
        #[cfg(not(windows))]
        assert!(
            real(&runner::parse_args(&[]).unwrap(), |_| {})
                .unwrap_err()
                .contains("Windows only")
        );
    }
}
