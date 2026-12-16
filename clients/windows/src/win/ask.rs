//! The Allow popup for commands the safety gate wants confirmed, and
//! bringing a window to the front.

use std::sync::mpsc::{Receiver, channel};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION,
    MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST, MB_YESNO, MessageBoxW, SetForegroundWindow,
};
use windows::core::{HSTRING, w};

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

/// Show "Allow?" on its own thread. No is the default button, so a stray
/// Enter never approves. The app that was in front gets the focus back.
pub fn ask(summary: String) -> Receiver<bool> {
    let (tx, rx) = channel();
    // SAFETY: a plain query. The handle crosses the thread as an integer.
    let before = unsafe { GetForegroundWindow() }.0 as isize;
    std::thread::spawn(move || {
        let summary: String = summary.chars().take(400).collect();
        let text = HSTRING::from(format!("Freefall wants to do this:\n\n{summary}\n\nAllow it?"));
        let style = MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION | MB_TOPMOST | MB_SYSTEMMODAL | MB_SETFOREGROUND;
        // SAFETY: valid strings for the duration of the call.
        let yes = unsafe { MessageBoxW(None, &text, w!("Freefall - allow this?"), style) } == IDYES;
        bring_to_front(HWND(before as *mut _));
        std::thread::sleep(std::time::Duration::from_millis(350));
        let _ = tx.send(yes);
    });
    rx
}
