//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|drive] [--private NAME] [--seconds N]
//! ```
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. A headless client denies every confirmation.

use crate::lines::{self, Line};
use serde_json::json;
use std::time::{Duration, Instant};

use crate::backend::Backends;
use crate::fakes;
use crate::privacy::{CaptureScope, TargetBinding, private_display};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::session::{Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// `--drive-consent`: the person running this typed it, so drive mode may
    /// take the real mouse and keyboard. Never implied by anything else.
    pub drive_consent: bool,
    /// `--script FILE`: run these strokes directly, with no brain choosing them.
    pub script: Option<String>,
    /// `--from N`: start the script at its N-th stroke line (1-based, blank
    /// and comment lines count), to continue after a stop.
    pub from: usize,
    /// `--resume`: continue after the last stroke the progress file records as done.
    pub resume: bool,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        drive_consent: false,
        script: None,
        from: 1,
        resume: false,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" => a.private = Some(value()?),
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--drive-consent" => a.drive_consent = true,
            "--script" => a.script = Some(value()?),
            "--resume" => a.resume = true,
            "--from" => a.from = value()?.parse().map_err(|_| "from must be a line number")?,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // TODO(drive): drive stays refused until (1) a consent flow exists and
    // (2) the drive fixes from the #55 review have run on a real Windows
    // desktop: held keys left out of the modifier guard and released on Esc
    // twice, takeover, a cut-short SendInput and exit (plan::Held,
    // Input::release_all, Client's Drop); takeover firing while a batch runs
    // (Client::poll_user before every command); drive points and keys
    // refused outside the target in Private mode (keys::require_on_target).
    // All are built and tested with fakes; none has run on Windows yet.
    // Drive moves the real mouse and keyboard, so the person who runs it must
    // say so (`--drive-consent`) and name the one app it may act on
    // (`--private NAME`): every point and key is refused outside that app's
    // windows. Esc twice stops it.
    if a.mode == Mode::Drive {
        if !a.drive_consent {
            return Err("drive mode takes your real mouse and keyboard: add --drive-consent to allow it".into());
        }
        if a.private.is_none() {
            return Err("drive mode needs --private NAME, so it can act only on that app".into());
        }
    }
    if a.drive_consent && a.mode != Mode::Drive {
        return Err("--drive-consent only applies to --mode drive".into());
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    Ok(a)
}

pub const USAGE: &str = "usage: --fake [--brain URL] [--text TEXT] [--mode dry-run|background|guide|drive] [--private NAME] [--seconds N] [--drive-consent]";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    exit_code(run_with_output(client_name, &a, backends, RunHooks::fake(), |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// How to ask the user about risky commands. None denies them.
    pub asker: Option<crate::session::Asker>,
}

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target and no user input.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            asker: None,
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    cfg.mode = a.mode;
    cfg.drive_consent = a.drive_consent;
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if cfg.platform.as_deref() == Some("windows") {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => private_display(hooks.target, displays, &backends.capture.windows())
                    .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    }
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    c.set_asker(hooks.asker);
    let created = c.start(Duration::from_secs(5))?;
    output(format!("session {} with {}", created.session, created.brain));
    c.capture_once()?;
    let start = Instant::now();
    let outcome = match (&a.text, &a.script) {
        (None, Some(path)) => strokes(&mut c, path, a.from, a.resume),
        // No task: stay connected for `--seconds` so control tools can use
        // this app (a connection check when `--seconds` is 0).
        (None, None) => hold(&mut c, Duration::from_secs(a.seconds), || start.elapsed()),
        (Some(text), _) => {
            c.send_text(text)?;
            wait_for_task(&mut c, Duration::from_secs(a.seconds), || start.elapsed())
        }
    };
    // Exit: let go of anything the agent still holds (the Drop does it too,
    // for error paths; this one reports what was released).
    let released = c.release_input();
    for r in &c.results {
        output(format!(
            "{} ok={} {}",
            r.cmd_id,
            r.ok,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    for s in &c.said {
        output(format!("say: {s}"));
    }
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    outcome
}

/// Run a script of strokes directly. Only clicks, drags, waits and the keys
/// Escape, Ctrl+A and Ctrl+X are allowed; anything else is refused before the
/// first stroke. The brain is not asked anything, so there is no model to
/// change the plan and nothing to confirm.
fn strokes<T: Transport>(c: &mut Client<T>, path: &str, from: usize, resume: bool) -> Result<(), String> {
    const KEYS: [&str; 3] = ["key Escape", "key ctrl+a", "key ctrl+x"];
    let progress = format!("{path}.progress.jsonl");
    let from = if resume {
        from.max(last_done(&progress) + 1)
    } else {
        from
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("script {path}: {e}"))?;
    let mut cmds = Vec::new();
    let mut texts = std::collections::HashMap::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if n + 1 < from || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let allowed = KEYS.contains(&line)
            || matches!(
                lines::parse(line).map_err(|e| format!("script line {}: {e}", n + 1))?,
                Line::Click { .. } | Line::Drag { .. } | Line::Wait { .. }
            );
        if !allowed {
            return Err(format!(
                "script line {}: only click, drag, wait and the three keys are allowed",
                n + 1
            ));
        }
        let cmd_id = format!("script-{n}");
        texts.insert(cmd_id.clone(), (n + 1, line.to_string()));
        let cmd = serde_json::from_value(json!({ "cmd_id": cmd_id, "line": line })).map_err(|e| e.to_string())?;
        cmds.push(cmd);
    }
    let first = texts
        .values()
        .min_by_key(|(n, _)| *n)
        .map(|(_, t)| t.clone())
        .unwrap_or_default();
    let outcome = c.run_direct(cmds);
    // Keep the history: the first command, then every stroke's result as it
    // was reported. Nothing is trimmed, so a long run stays complete.
    let stamp = |r: std::time::SystemTime| r.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut out = String::new();
    if !std::path::Path::new(&progress).exists() {
        out.push_str(
            &json!({ "script": path, "first_command": first, "started": stamp(std::time::SystemTime::now()) })
                .to_string(),
        );
        out.push('\n');
    }
    for r in &c.results {
        if let Some((line, text)) = texts.get(&r.cmd_id) {
            out.push_str(&json!({ "line": line, "command": text, "ok": r.ok, "error": r.error, "at": stamp(std::time::SystemTime::now()) }).to_string());
            out.push('\n');
        }
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&progress) {
        let _ = f.write_all(out.as_bytes());
    }
    outcome
}

/// The highest script line the progress file records as done (0 when none).
fn last_done(progress: &str) -> usize {
    std::fs::read_to_string(progress)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["ok"] == true)
        .filter_map(|v| v["line"].as_u64())
        .max()
        .unwrap_or(0) as usize
}

/// Answer the brain with no task until `budget` is spent, or Esc twice.
fn hold<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    while elapsed() < budget {
        c.poll_user()?;
        if c.stopped() {
            break;
        }
        c.pump(Duration::from_millis(100))?;
        if elapsed().saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    Ok(())
}

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        if let Some(BrainEvent::TaskUpdated(t)) = event {
            match t.state.as_str() {
                "done" => return Ok(()),
                "stopped" => return Err("task stopped".into()),
                _ => {}
            }
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    Err(TASK_TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn script_flag_takes_a_file_and_no_text() {
        let a = parse_args(&s(&[
            "--mode",
            "drive",
            "--drive-consent",
            "--private",
            "mspaint",
            "--script",
            "x.txt",
        ]))
        .unwrap();
        assert_eq!(a.script.as_deref(), Some("x.txt"));
        assert!(a.text.is_none());
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget));
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn dry_run_is_the_default_and_drive_is_refused() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(parse_args(&s(&["--mode", "drive"])).is_err());
        // Drive needs the explicit flag and one named app, nothing less.
        assert!(parse_args(&s(&["--mode", "drive", "--private", "Paint"])).is_err());
        assert!(parse_args(&s(&["--mode", "drive", "--drive-consent"])).is_err());
        assert!(parse_args(&s(&["--drive-consent"])).is_err());
        let d = parse_args(&s(&["--mode", "drive", "--drive-consent", "--private", "mspaint"])).unwrap();
        assert!((d.mode, d.drive_consent) == (Mode::Drive, true));
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
