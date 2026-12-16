//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::time::Duration;

use freefall_client_core::backend::Input;
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WindowFromPoint,
};

use super::probe;
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// topmost window. Each candidate must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    let mut shown: Option<(f64, f64)> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                // Show the agent's own pointer getting there first; the real one stays put.
                let press = matches!(msg, 0x0201 | 0x0204 | 0x0207);
                if press || shown != Some((x, y)) {
                    std::thread::sleep(super::overlay::agent_point(x, y, press));
                    shown = Some((x, y));
                }
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: plain queries; the result is checked before use.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: as above.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// `send`, but the pointer travels to each absolute move instead of jumping
/// there, so the person watching can follow what the agent does.
/// FREEFALL_CURSOR=off sends the records as they are.
fn send_visibly(records: &[Record], screen: keys::VirtualScreen) -> usize {
    if std::env::var("FREEFALL_CURSOR").is_ok_and(|v| v == "off") {
        return send(records);
    }
    let mut sent = 0;
    for r in records {
        if let Record::Mouse { dx, dy, flags, .. } = *r {
            super::overlay::agent_active(flags & 0x002A != 0);
            if flags & 0x8001 == 0x8001 {
                glide(dx, dy, flags & 0xC001, screen);
            }
        }
        if send(std::slice::from_ref(r)) < 1 {
            break;
        }
        sent += 1;
    }
    sent
}

fn glide(dx: i32, dy: i32, flags: u32, screen: keys::VirtualScreen) {
    let mut p = POINT::default();
    // SAFETY: a plain read into a valid out pointer.
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return;
    }
    let norm = |v: i32, origin: i32, size: i32| (v - origin) as f64 * 65535.0 / (size - 1).max(1) as f64;
    let (x0, y0) = (norm(p.x, screen[0], screen[2]), norm(p.y, screen[1], screen[3]));
    let dist = ((dx as f64 - x0).powi(2) + (dy as f64 - y0).powi(2)).sqrt();
    if dist < 300.0 {
        return;
    }
    let steps = (dist / 700.0).clamp(10.0, 38.0) as i32;
    for k in 1..steps {
        let t = k as f64 / steps as f64;
        let t = t * t * (3.0 - 2.0 * t);
        let step = Record::Mouse {
            dx: (x0 + (dx as f64 - x0) * t) as i32,
            dy: (y0 + (dy as f64 - y0) * t) as i32,
            data: 0,
            flags,
        };
        if send(&[step]) < 1 {
            return;
        }
        super::overlay::agent_active(false);
        std::thread::sleep(Duration::from_millis(14));
    }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

/// Ctrl+A and nothing else.
fn is_select_all(events: &[PlannedEvent]) -> bool {
    let downs: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            PlannedEvent::KeyDown { key } => Some(key.to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    matches!(downs.as_slice(), [m, a] if a == "a" && matches!(m.as_str(), "ctrl" | "control"))
}

/// Classic Win32 edit controls ignore Ctrl+A, so typing would append to what
/// is there. Select their text with EM_SETSEL; other controls are left alone.
fn select_all_in_classic_edit(target: Option<TargetBinding>) {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, SMTO_ABORTIFHUNG, SendMessageTimeoutW};
    const EM_SETSEL: u32 = 0x00B1;
    // A sent message overtakes queued input: let the click before it land first.
    std::thread::sleep(Duration::from_millis(150));
    let h = match target {
        Some(t) => match focus_window(t) {
            Ok(h) => h,
            Err(_) => return,
        },
        None => {
            let mut gui = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: plain queries into a sized struct.
            let ok =
                unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(GetForegroundWindow(), None), &mut gui).is_ok() };
            if !ok || gui.hwndFocus.is_invalid() {
                return;
            }
            gui.hwndFocus
        }
    };
    let mut name = [0u16; 128];
    // SAFETY: a valid buffer; the message carries no pointers.
    unsafe {
        let n = GetClassNameW(h, &mut name).max(0) as usize;
        let class = String::from_utf16_lossy(&name[..n]).to_ascii_uppercase();
        if class == "EDIT" || class.starts_with("WINDOWSFORMS10.EDIT.") {
            SendMessageTimeoutW(h, EM_SETSEL, WPARAM(0), LPARAM(-1), SMTO_ABORTIFHUNG, 500, None);
        }
    }
}

/// True if Esc is down or was pressed since the last call.
fn esc_pressed() -> bool {
    // SAFETY: GetAsyncKeyState only reads key state.
    unsafe { GetAsyncKeyState(0x1B) != 0 }
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        if let Some((count, color)) = events.iter().find_map(|e| match e {
            PlannedEvent::Track { count, color } => Some((*count, *color)),
            _ => None,
        }) {
            return self.track(count, color, target.ok_or("no_target_app")?);
        }
        if !events.iter().any(|e| matches!(e, PlannedEvent::Sleep { .. })) {
            let via = self.drive_once(events, target)?;
            if is_select_all(events) {
                select_all_in_classic_edit(target);
            }
            return Ok(via);
        }
        // A long paced run stops between clicks on Esc.
        esc_pressed();
        for part in events.split_inclusive(|e| matches!(e, PlannedEvent::Sleep { .. })) {
            if esc_pressed() {
                return Err("bad_command: stopped by the user".into());
            }
            self.drive_once(part, target)?;
        }
        Ok("hid-events")
    }

    /// Click wherever `color` is in the target's front window, up to `count`
    /// times or 25 seconds. Esc, or moving the mouse yourself, stops it.
    fn track(&mut self, count: u32, color: u32, target: TargetBinding) -> Result<&'static str, String> {
        esc_pressed();
        let start = std::time::Instant::now();
        let mut placed: Option<(i32, i32)> = None;
        let mut clicks = 0;
        while clicks < count && start.elapsed() < Duration::from_secs(25) {
            if esc_pressed() {
                return Err("bad_command: stopped by the user".into());
            }
            let mut p = POINT::default();
            // SAFETY: plain reads into valid out pointers.
            let front = unsafe {
                let _ = GetCursorPos(&mut p);
                GetForegroundWindow()
            };
            if placed.is_some_and(|(x, y)| (p.x - x).abs() + (p.y - y).abs() > 24) {
                return Err("bad_command: stopped, the user moved the mouse".into());
            }
            if !owned_by(front, target) {
                return Err("off_target_window".into());
            }
            let Some((x, y)) = super::track::find(front, color, placed.unwrap_or((p.x, p.y))) else {
                std::thread::sleep(Duration::from_millis(30));
                continue;
            };
            let button = freefall_client_core::lines::Button::Left;
            let events = [
                PlannedEvent::MouseMove {
                    x: x as f64,
                    y: y as f64,
                },
                PlannedEvent::MouseDown { button },
                PlannedEvent::MouseUp { button },
            ];
            super::overlay::agent_active(true);
            // No glide: the target would be gone by the time the pointer arrived.
            let (screen, layout) = screen_and_layout();
            // SAFETY: a plain query; the window is checked against the target.
            let under = unsafe { WindowFromPoint(POINT { x, y }) };
            if !owned_by(under, target) {
                return Err("off_target_window".into());
            }
            keys::drive(
                &events,
                screen,
                &layout_fn(layout),
                &mut self.held,
                &mut |records: &[Record]| send(records),
                &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            )?;
            placed = Some((x, y));
            clicks += 1;
            std::thread::sleep(Duration::from_millis(140));
        }
        if clicks == 0 {
            return Err(format!(
                "bad_command: nothing with color #{color:06x} appeared in the window"
            ));
        }
        Ok("hid-events")
    }

    fn drive_once(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, layout) = screen_and_layout();
        keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut |records: &[Record]| send_visibly(records, screen),
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
        )?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        let has = |f: fn(&PlannedEvent) -> bool| events.iter().any(f);
        let verb = if has(|e| matches!(e, PlannedEvent::Unicode { .. })) {
            "Typing"
        } else if has(|e| matches!(e, PlannedEvent::Scroll { .. })) {
            "Scrolling"
        } else if has(|e| matches!(e, PlannedEvent::MouseDown { .. })) {
            "Clicking"
        } else if has(|e| matches!(e, PlannedEvent::MouseMove { .. })) {
            "Moving"
        } else {
            "Pressing keys"
        };
        super::overlay::agent_doing(verb);
        super::status::set(verb);
        if mode == Mode::Drive {
            super::overlay::agent_active(false);
        }
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn focus_app(&mut self, name: &str) -> Result<TargetBinding, String> {
        let to = super::find_target(name)?;
        let window = probe::windows()
            .into_iter()
            .find(|(_, w)| w.on_screen && w.owner == to)
            .map(|(h, _)| probe::hwnd(h))
            .ok_or("off_target_window")?;
        super::ask::bring_to_front(window);
        std::thread::sleep(Duration::from_millis(400));
        // SAFETY: a plain query.
        if !owned_by(unsafe { GetForegroundWindow() }, to) {
            return Err(format!("off_target_window: Windows did not bring {name} to the front"));
        }
        Ok(to)
    }

    fn status(&mut self, text: &str) {
        super::status::set(text);
    }

    fn refocus(&mut self, to: TargetBinding) {
        // SAFETY: a plain query.
        if owned_by(unsafe { GetForegroundWindow() }, to) {
            return;
        }
        if let Some((h, _)) = probe::windows().into_iter().find(|(_, w)| w.on_screen && w.owner == to) {
            super::ask::give_back(probe::hwnd(h));
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, layout) = screen_and_layout();
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}
