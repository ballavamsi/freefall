//! `--open NAME`: open an app the way a person does. The Windows key opens
//! Start from any window, the app name is typed into its search box, and
//! Enter starts the first match. Only these keys are sent.

use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
    VIRTUAL_KEY, VK_LWIN, VK_R, VK_RETURN, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};

/// Marks the keys as the agent's own, like the drive-mode records.
const EVENT_TAG: usize = 0x46_52_45_45; // "FREE"

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    input(vk.0, 0, flags)
}

fn unicode(c: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    input(0, c, flags)
}

fn input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    }
}

fn send(events: &[INPUT]) -> Result<(), String> {
    // SAFETY: a valid slice of INPUT records, sized correctly.
    let sent = unsafe { SendInput(events, size_of::<INPUT>() as i32) };
    if sent as usize == events.len() {
        Ok(())
    } else {
        Err("SendInput was refused (another app may be blocking input)".into())
    }
}

/// Open `name` through Start. Returns once the name is typed and Enter sent.
pub fn open_app(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("open needs an app name".into());
    }
    send(&[key(VK_LWIN, false), key(VK_LWIN, true)])?;
    std::thread::sleep(Duration::from_millis(900));
    for c in name.encode_utf16() {
        send(&[unicode(c, false), unicode(c, true)])?;
        std::thread::sleep(Duration::from_millis(40));
    }
    std::thread::sleep(Duration::from_millis(1200));
    send(&[key(VK_RETURN, false), key(VK_RETURN, true)])
}

/// `--volume up|down|mute [N]`: press the volume key N times (default 1).
pub fn volume(what: &str, times: u32) -> Result<(), String> {
    let vk = match what {
        "up" => VK_VOLUME_UP,
        "down" => VK_VOLUME_DOWN,
        "mute" => VK_VOLUME_MUTE,
        _ => return Err("volume is up, down or mute".into()),
    };
    for _ in 0..times.clamp(1, 50) {
        send(&[key(vk, false), key(vk, true)])?;
        std::thread::sleep(Duration::from_millis(60));
    }
    Ok(())
}

/// `--run TEXT`: Win+R, type TEXT (a command or a `ms-settings:` page), Enter.
pub fn run(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("run needs text, such as ms-settings:sound".into());
    }
    send(&[
        key(VK_LWIN, false),
        key(VK_R, false),
        key(VK_R, true),
        key(VK_LWIN, true),
    ])?;
    std::thread::sleep(Duration::from_millis(700));
    for c in text.encode_utf16() {
        send(&[unicode(c, false), unicode(c, true)])?;
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(300));
    send(&[key(VK_RETURN, false), key(VK_RETURN, true)])
}
