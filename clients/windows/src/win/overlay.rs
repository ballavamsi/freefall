//! The drawing layer: one topmost, click-through, transparent window over the
//! whole virtual screen, on its own thread. Shapes come from the session as
//! global physical pixels (the process is per-monitor DPI aware).
//!
//! Drawings are hand-drawn: `freefall_client_core::ink` plans wobbly pen
//! strokes with a start time each, and this file reveals them in real time
//! (anti-aliased round brush with pen pressure, a translucent marker for
//! highlights) and writes the label out in a handwriting font. Drawings stay
//! about 6 s, then fade. The window is excluded from screen capture (so the
//! frames the brain gets never contain its own marks) and never takes focus
//! or mouse input.
//!
//! Look: `FREEFALL_DRAW_FONT` (default "Ink Free", then "Segoe Script", then
//! "Segoe UI"), `FREEFALL_DRAW_COLOR` (RRGGBB, the pen colour) and
//! `FREEFALL_DRAW_SIZE` (label height in pixels, default 34).

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use freefall_client_core::backend::Overlay;
use freefall_client_core::draw::Shape;
use freefall_client_core::ink::{self, Pen, Plan, Stroke};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const MAX_ITEMS: usize = 24;
const WM_SHAPES: u32 = WM_APP + 1;
const FRAME_MS: u32 = 16;
const FONTS: [&str; 3] = ["Ink Free", "Segoe Script", "Segoe UI"];

/// A rendered label: coverage 0..255 for the text, and the same dilated for an outline.
struct Mask {
    w: usize,
    h: usize,
    pad: usize,
    text: Vec<u8>,
    halo: Vec<u8>,
}

struct Item {
    plan: Plan,
    born: Instant,
    mask: Option<Mask>,
}

struct Style {
    font: String,
    pen: Option<u32>,
    size: i32,
}

static ITEMS: OnceLock<Mutex<Vec<Item>>> = OnceLock::new();
static STYLE: OnceLock<Mutex<Style>> = OnceLock::new();
static ORIGIN: [AtomicIsize; 2] = [AtomicIsize::new(0), AtomicIsize::new(0)];
static IN_CAPTURES: AtomicBool = AtomicBool::new(false);
static SEED: AtomicU64 = AtomicU64::new(0x5EED);
static WAS_DRAWING: AtomicBool = AtomicBool::new(false);

/// A pointer glide: from, to, start, duration.
type Glide = ((f32, f32), (f32, f32), Instant, Duration);

/// The agent cursor: shown while the agent is driving the pointer.
#[derive(Default)]
struct AgentCursor {
    until: Option<Instant>,
    click: Option<Instant>,
    mask: Option<Mask>,
    /// Background mode: the agent's own pointer, as (from, to, start, duration).
    /// None in drive mode, where the glow follows the real pointer.
    path: Option<Glide>,
}

impl AgentCursor {
    fn own_position(&self, now: Instant) -> Option<(f32, f32)> {
        let (from, to, start, dur) = self.path?;
        let t = (now.saturating_duration_since(start).as_secs_f32() / dur.as_secs_f32()).min(1.0);
        let t = t * t * (3.0 - 2.0 * t);
        Some((from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t))
    }
}

/// Move the agent's own (second) pointer to a screen point without touching
/// the real one. Returns how long the glide takes.
pub fn agent_point(x: f64, y: f64, click: bool) -> Duration {
    let Ok(mut a) = AGENT.lock() else { return Duration::ZERO };
    let now = Instant::now();
    let to = (x as f32, y as f32);
    let visible = a.until.is_some_and(|u| u > now);
    let from = a
        .own_position(now)
        .filter(|_| visible)
        .unwrap_or((to.0 + 260.0, to.1 + 220.0));
    let dist = (to.0 - from.0).hypot(to.1 - from.1);
    let dur = Duration::from_millis((dist * 0.6).clamp(60.0, 550.0) as u64);
    a.path = Some((from, to, now, dur));
    a.until = Some(now + dur + Duration::from_millis(1800));
    if click {
        a.click = Some(now + dur);
    }
    dur
}

/// "Freefall is active", top centre of the primary screen. Only the
/// `--indicator` process shows it, so a run does not draw a second badge.
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn show_badge() {
    ACTIVE.store(true, Ordering::Relaxed);
}
static PILL: Mutex<Option<Mask>> = Mutex::new(None);
static PILL_TEXT: Mutex<String> = Mutex::new(String::new());

fn draw_active(c: &mut Canvas, ox: f32, oy: f32) -> bool {
    if !ACTIVE.load(Ordering::Relaxed) || super::ask::setting("indicator", "true") != "true" {
        return false;
    }
    let opacity = super::ask::setting("opacity", "95")
        .parse::<u32>()
        .unwrap_or(95)
        .clamp(20, 100);
    let Ok(mut pill) = PILL.lock() else { return false };
    let text = super::status::current().unwrap_or_else(|| "Freefall is active".into());
    let Ok(mut shown) = PILL_TEXT.lock() else { return false };
    if pill.is_none() || *shown != text {
        *pill = make_mask(&text, "Segoe UI Semibold", 24);
        *shown = text;
    }
    drop(shown);
    let Some(m) = pill.as_ref() else { return false };
    // SAFETY: a plain system metric read; the primary screen starts at (0, 0).
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) } as f32;
    let (tw, th) = ((m.w - 2 * m.pad) as f32, (m.h - 2 * m.pad) as f32);
    let (tx, ty) = ((screen_w - tw) / 2.0 + 48.0 - ox, 34.0 - oy);
    let r = th / 2.0 + 7.0;
    let mut k = 0.0;
    while k <= tw {
        c.dab(tx + k, ty + th / 2.0, r, 0.94, 0x24_20_2B);
        k += 4.0;
    }
    for row in 0..m.h {
        for col in 0..m.w {
            let cov = m.text[row * m.w + col] as u32;
            let (qx, qy) = (
                tx as i32 + col as i32 - m.pad as i32,
                ty as i32 + row as i32 - m.pad as i32,
            );
            if cov == 0 || qx < 0 || qy < 0 || qx >= c.w || qy >= c.h {
                continue;
            }
            let mix = |lo: u32| lo + (255 - lo) * cov / 255;
            // SAFETY: bounds checked above.
            unsafe {
                *c.bits.add((qy * c.w + qx) as usize) = 0xFF00_0000 | (mix(0x24) << 16) | (mix(0x20) << 8) | mix(0x2B)
            };
        }
    }
    // The icon: a parachute on a charcoal disc, left of the label.
    let (cx, cy) = (tx - r - 42.0, ty + th / 2.0);
    let segment = |px: f32, py: f32, a: (f32, f32), b: (f32, f32)| {
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let t = (((px - a.0) * ex + (py - a.1) * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        (px - a.0 - ex * t).hypot(py - a.1 - ey * t)
    };
    for iy in -40i32..=40 {
        for ix in -40i32..=40 {
            let (fx, fy) = (ix as f32, iy as f32);
            let dist = fx.hypot(fy);
            let scallop = 3.5 * (fx * std::f32::consts::PI / 16.0).sin().abs();
            let canopy = fx.hypot(fy + 3.0) <= 24.0 && fy <= -3.0 - scallop;
            let cords = [-22.0, 0.0, 22.0]
                .iter()
                .any(|&x| segment(fx, fy, (x, -3.0), (0.0, 17.0)) <= 1.3);
            let (alpha, color) = if canopy {
                (1.0, if fx.abs() < 8.0 { 0xFF_A0_5C } else { 0xF2_5C_3B })
            } else if cords || fx.hypot(fy - 20.0) <= 5.5 {
                (1.0, 0xFF_F4_EA)
            } else if dist <= 34.0 {
                (1.0, 0x24_20_2B)
            } else if dist <= 36.0 {
                (1.0, 0xF2_5C_3B)
            } else {
                (0.35 * (1.0 - (dist - 36.0) / 10.0).max(0.0).powi(2), 0xFF_A0_5C)
            };
            c.put(cx as i32 + ix, cy as i32 + iy, alpha, color);
        }
    }
    // The indicator is drawn first, so everything in its box is its own.
    let (x0, x1) = ((cx - 50.0) as i32, (tx + tw + r + 4.0) as i32);
    for y in ((cy - 50.0) as i32).max(0)..((cy + 50.0) as i32).min(c.h) {
        for x in x0.max(0)..x1.min(c.w) {
            // SAFETY: bounds clamped to the canvas. Premultiplied, so every channel scales.
            let px = unsafe { &mut *c.bits.add((y * c.w + x) as usize) };
            if *px != 0 {
                *px = (0..4).fold(0, |out, i| {
                    out | ((((*px >> (8 * i)) & 0xFF) * opacity / 100) << (8 * i))
                });
            }
        }
    }
    true
}

static AGENT: Mutex<AgentCursor> = Mutex::new(AgentCursor {
    until: None,
    click: None,
    mask: None,
    path: None,
});

/// Tell the overlay the agent is moving the pointer now (`click`: it is
/// about to press a button). The glow follows the pointer for a moment.
pub fn agent_active(click: bool) {
    if let Ok(mut a) = AGENT.lock() {
        let now = Instant::now();
        a.path = None;
        a.until = Some(now + Duration::from_millis(1800));
        if click {
            a.click = Some(now);
        }
    }
}

static DOING: Mutex<Option<&'static str>> = Mutex::new(None);

/// What the agent is doing now ("Clicking"); the pointer's tag shows it with the task.
pub fn agent_doing(verb: &'static str) {
    let changed = DOING.lock().is_ok_and(|mut d| d.replace(verb) != Some(verb));
    if changed {
        if let Ok(mut a) = AGENT.lock() {
            a.mask = None;
        }
    }
}

fn tag_text() -> String {
    let Some(verb) = DOING.lock().ok().and_then(|d| *d) else {
        return "Freefall".into();
    };
    let task = std::env::args()
        .skip_while(|a| a != "--text")
        .nth(1)
        .unwrap_or_default();
    let task = task.split_whitespace().collect::<Vec<_>>().join(" ");
    match task.char_indices().nth(42) {
        _ if task.is_empty() => verb.into(),
        Some((end, _)) => format!("{verb} \u{b7} {}\u{2026}", task[..end].trim_end()),
        None => format!("{verb} \u{b7} {task}"),
    }
}

/// Signed distance from (px, py) to the agent's pointer polygon (tip at the
/// origin), negative inside.
fn pointer_distance(px: f32, py: f32) -> f32 {
    const V: [(f32, f32); 7] = [
        (6.0, 6.0),
        (6.0, 66.0),
        (21.0, 51.0),
        (33.0, 76.0),
        (46.0, 70.0),
        (34.0, 46.0),
        (55.0, 46.0),
    ];
    let mut best = f32::MAX;
    let mut inside = false;
    let mut j = V.len() - 1;
    for (i, &b) in V.iter().enumerate() {
        let a = V[j];
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let t = (((px - a.0) * ex + (py - a.1) * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        best = best.min((px - a.0 - ex * t).hypot(py - a.1 - ey * t));
        if (a.1 > py) != (b.1 > py) && px < a.0 + ex * (py - a.1) / ey {
            inside = !inside;
        }
        j = i;
    }
    if inside { -best } else { best }
}

/// The agent's pointer: a coral arrow with a white edge in a warm glow, a name tag, and a ripple on clicks. True while visible.
fn draw_agent(c: &mut Canvas, ox: f32, oy: f32) -> bool {
    const FILL: u32 = 0xF2_5C_3B;
    const WARM: u32 = 0xFF_A0_5C;
    let Ok(mut a) = AGENT.lock() else { return false };
    let now = Instant::now();
    let Some(left) = a.until.and_then(|u| u.checked_duration_since(now)) else {
        return false;
    };
    let mut p = POINT::default();
    if let Some((px, py)) = a.own_position(now) {
        p = POINT {
            x: px as i32,
            y: py as i32,
        };
    // SAFETY: a plain read into a valid out pointer.
    } else if unsafe { GetCursorPos(&mut p) }.is_err() {
        return false;
    }
    let fade = (left.as_secs_f32() / 0.4).min(1.0);
    let (x, y) = (p.x as f32 - ox, p.y as f32 - oy);
    const SCALE: f32 = 0.43;
    const ROUND: f32 = 2.5 * SCALE; // corner radius of the arrow
    const EDGE: f32 = 5.0 * SCALE; // white border
    const GLOW: f32 = 58.0 * SCALE;
    let pad = GLOW as i32 + 8;
    for iy in -pad..(80 + pad) {
        for ix in -pad..(80 + pad) {
            let d = pointer_distance((ix as f32 + 0.5) / SCALE, (iy as f32 + 0.5) / SCALE) * SCALE - ROUND;
            let (alpha, color) = if d <= 0.0 {
                (1.0, FILL)
            } else if d <= EDGE {
                (1.0, 0xFF_FF_FF)
            } else if d <= EDGE + 1.0 {
                (EDGE + 1.0 - d, 0xFF_FF_FF)
            } else {
                (0.55 * (1.0 - (d - EDGE) / GLOW).max(0.0).powi(2), WARM)
            };
            c.put(x as i32 + ix, y as i32 + iy, alpha * fade, color);
        }
    }
    if let Some(t) = a
        .click
        .and_then(|t| now.checked_duration_since(t))
        .map(|t| t.as_secs_f32())
        .filter(|t| *t < 0.6)
    {
        let r = 30.0 + t * 150.0;
        for k in 0..240 {
            let ang = k as f32 * std::f32::consts::TAU / 240.0;
            c.dab(x + r * ang.cos(), y + r * ang.sin(), 3.2, (1.0 - t / 0.6) * fade, WARM);
        }
    }
    if a.mask.is_none() {
        a.mask = make_mask(&tag_text(), "Segoe UI Semibold", 18);
    }
    if let Some(m) = &a.mask {
        let (tx, ty) = (x + 72.0 * SCALE, y + 72.0 * SCALE);
        let (tw, th) = ((m.w - 2 * m.pad) as f32, (m.h - 2 * m.pad) as f32);
        let r = th / 2.0 + 4.0;
        let mut k = 0.0;
        while k <= tw {
            c.dab(tx + k, ty + th / 2.0, r, fade, 0x24_20_2B);
            k += 4.0;
        }
        // White text straight onto the pill (the mask's dark outline is not needed).
        for row in 0..m.h {
            for col in 0..m.w {
                let cov = m.text[row * m.w + col] as u32;
                let (qx, qy) = (
                    tx as i32 + col as i32 - m.pad as i32,
                    ty as i32 + row as i32 - m.pad as i32,
                );
                if cov == 0 || qx < 0 || qy < 0 || qx >= c.w || qy >= c.h {
                    continue;
                }
                let mix = |lo: u32| lo + (255 - lo) * cov / 255;
                let col32 = 0xFF00_0000 | (mix(0x24) << 16) | (mix(0x20) << 8) | mix(0x2B);
                if fade >= 0.99 {
                    // SAFETY: bounds checked above.
                    unsafe { *c.bits.add((qy * c.w + qx) as usize) = col32 };
                }
            }
        }
    }
    true
}

fn items() -> &'static Mutex<Vec<Item>> {
    ITEMS.get_or_init(|| Mutex::new(Vec::new()))
}

fn style() -> &'static Mutex<Style> {
    STYLE.get_or_init(|| {
        let pen = std::env::var("FREEFALL_DRAW_COLOR")
            .ok()
            .and_then(|c| u32::from_str_radix(c.trim().trim_start_matches('#'), 16).ok())
            .filter(|c| *c <= 0xFF_FF_FF);
        let size = std::env::var("FREEFALL_DRAW_SIZE")
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .map_or(34, |s| s.clamp(12, 120));
        let font = std::env::var("FREEFALL_DRAW_FONT").unwrap_or_else(|_| FONTS[0].to_string());
        Mutex::new(Style { font, pen, size })
    })
}

pub struct WinOverlay {
    hwnd: isize,
}

impl WinOverlay {
    pub fn new() -> Result<Self, String> {
        Self::with_capture(std::env::var_os("FREEFALL_OVERLAY_VISIBLE").is_some())
    }

    /// `in_captures`: let screenshots and screen sharing include the drawings
    /// (the protocol's `draw.visible`). Off by default, so the model never sees
    /// its own marks unless asked to.
    pub fn with_capture(in_captures: bool) -> Result<Self, String> {
        IN_CAPTURES.store(in_captures, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel::<Result<isize, String>>();
        std::thread::Builder::new()
            .name("freefall-overlay".into())
            .spawn(move || run(tx))
            .map_err(|e| format!("overlay thread: {e}"))?;
        let hwnd = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "the overlay window did not start".to_string())??;
        let overlay = WinOverlay { hwnd };
        overlay.poke();
        Ok(overlay)
    }

    /// Change the label font for new drawings (any installed font name).
    pub fn set_font(&self, name: &str) {
        if let Ok(mut s) = style().lock() {
            s.font = name.to_string();
        }
    }

    fn poke(&self) {
        // SAFETY: posts a message to our own window; fails harmlessly once it is gone.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_SHAPES, WPARAM(0), LPARAM(0));
        }
    }
}

impl Overlay for WinOverlay {
    fn show(&mut self, shape: Shape) -> Result<(), String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() as u64);
        let seed = SEED.fetch_add(0x9E37_79B9, Ordering::Relaxed) ^ nanos;
        {
            let mut v = items().lock().map_err(|_| "overlay state poisoned")?;
            v.push(Item {
                plan: ink::plan(&shape, seed),
                born: Instant::now(),
                mask: None,
            });
            let extra = v.len().saturating_sub(MAX_ITEMS);
            v.drain(..extra); // the oldest go first
        }
        self.poke();
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        items().lock().map_err(|_| "overlay state poisoned")?.clear();
        self.poke();
        Ok(())
    }

    fn set_style(&mut self, key: &str, value: &str) -> Result<(), String> {
        let mut s = style().lock().map_err(|_| "overlay state poisoned")?;
        match key {
            "font" => s.font = value.to_string(),
            "color" => {
                s.pen = Some(
                    u32::from_str_radix(value.trim().trim_start_matches('#'), 16)
                        .ok()
                        .filter(|c| *c <= 0xFF_FF_FF)
                        .ok_or("color is RRGGBB")?,
                )
            }
            "size" => {
                s.size = value
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| "size is a number")?
                    .clamp(12, 120)
            }
            _ => return Err(format!("unknown overlay style {key}")),
        }
        Ok(())
    }
}

impl Drop for WinOverlay {
    fn drop(&mut self) {
        // A run often ends right after its last drawing: let what is on
        // screen finish and fade before the window goes away.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            let done = items().lock().map_or(true, |v| {
                v.iter()
                    .all(|i| i.born.elapsed().as_secs_f32() >= i.plan.total_s + ink::HOLD_S + ink::FADE_S)
            });
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // SAFETY: closes our own window; its thread then ends.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        items().lock().map(|mut v| v.clear()).ok();
    }
}

// ------------------------------------------------------------------ the canvas

/// A 32-bit premultiplied BGRA bitmap the size of the virtual screen.
struct Canvas {
    w: i32,
    h: i32,
    bits: *mut u32,
    dc: HDC,
    bmp: HBITMAP,
}

impl Canvas {
    /// # Safety
    /// Called on the overlay thread; the canvas is dropped on it too.
    unsafe fn new(w: i32, h: i32) -> windows::core::Result<Canvas> {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            ReleaseDC(None, screen);
            SelectObject(dc, bmp.into());
            Ok(Canvas {
                w,
                h,
                bits: bits as *mut u32,
                dc,
                bmp,
            })
        }
    }

    fn clear(&mut self) {
        // SAFETY: `bits` is the w*h*4 byte DIB section this canvas owns.
        unsafe { std::ptr::write_bytes(self.bits, 0, (self.w * self.h) as usize) };
    }

    /// Write a pixel if it is stronger than what is there (no darkening where
    /// strokes overlap). `a` is 0..1, colour 0xRRGGBB.
    #[inline]
    fn put(&mut self, x: i32, y: i32, a: f32, color: u32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || a <= 0.0 {
            return;
        }
        let a8 = (a.min(1.0) * 255.0 + 0.5) as u32;
        // SAFETY: bounds checked above.
        let px = unsafe { &mut *self.bits.add((y * self.w + x) as usize) };
        if a8 <= (*px >> 24) {
            return;
        }
        let ch = |shift: u32| ((color >> shift) & 0xFF) * a8 / 255;
        *px = (a8 << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0);
    }

    /// A soft round dab centred on (cx, cy).
    fn dab(&mut self, cx: f32, cy: f32, r: f32, alpha: f32, color: u32) {
        let (x0, x1) = ((cx - r - 1.0).floor() as i32, (cx + r + 1.0).ceil() as i32);
        let (y0, y1) = ((cy - r - 1.0).floor() as i32, (cy + r + 1.0).ceil() as i32);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let cov = (r + 0.5 - d).clamp(0.0, 1.0);
                self.put(x, y, cov * alpha, color);
            }
        }
    }

    fn stroke(&mut self, s: &Stroke, p: f32, opacity: f32, ox: f32, oy: f32, pen_override: Option<u32>) {
        let n = s.pts.len();
        if n < 2 || p <= 0.0 {
            return;
        }
        let color = match (s.pen, pen_override) {
            (Pen::Pen, Some(c)) if s.color == ink::PEN_RED => c,
            _ => s.color,
        };
        let alpha = opacity * if s.pen == Pen::Marker { 0.40 } else { 1.0 };
        let upto = p * (n - 1) as f32;
        let last = (upto.floor() as usize).min(n - 2);
        let frac_last = (upto - last as f32).clamp(0.0, 1.0);
        for i in 0..=last {
            let (a, b) = (s.pts[i], s.pts[i + 1]);
            let end = if i == last { frac_last } else { 1.0 };
            let (dx, dy) = ((b.0 - a.0) * end, (b.1 - a.1) * end);
            let len = (dx * dx + dy * dy).sqrt();
            let r_here = |u: f32| {
                let t = (i as f32 + u * end) / (n - 1) as f32;
                let press = if s.pen == Pen::Marker { 1.0 } else { ink::pressure(t) };
                (s.width * press / 2.0).max(0.8)
            };
            let step = (r_here(0.0) * 0.35).clamp(0.5, 3.0);
            let count = (len / step).ceil().max(1.0) as usize;
            for k in 0..=count {
                let u = k as f32 / count as f32;
                self.dab(a.0 + dx * u - ox, a.1 + dy * u - oy, r_here(u), alpha, color);
            }
        }
    }

    fn text(&mut self, m: &Mask, x: f32, y: f32, reveal: f32, opacity: f32) {
        let shown = ((m.w - 2 * m.pad) as f32 * reveal) as usize + m.pad; // columns written so far
        let (x0, y0) = (x.round() as i32 - m.pad as i32, y.round() as i32 - m.pad as i32);
        for row in 0..m.h {
            for col in 0..m.w.min(shown + m.pad) {
                let i = row * m.w + col;
                let (px, py) = (x0 + col as i32, y0 + row as i32);
                let h = m.halo[i] as f32 / 255.0;
                if h > 0.0 {
                    self.put(px, py, h * 0.78 * opacity, 0x10_10_18);
                }
                if col < shown {
                    let t = m.text[i] as f32 / 255.0;
                    if t > 0.0 {
                        self.put(px, py, t * opacity, 0xFF_FF_FF);
                    }
                }
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: objects created in `new`, released once.
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

thread_local! {
    static CANVAS: RefCell<Option<Canvas>> = const { RefCell::new(None) };
}

// ------------------------------------------------------------------ text

/// Render `text` with GDI into a coverage mask. Falls back through [`FONTS`] when
/// the wanted font is not installed.
fn make_mask(text: &str, font: &str, px: i32) -> Option<Mask> {
    let pad = 5usize;
    // SAFETY: GDI on a private memory DC and objects released before returning.
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut chosen = None;
        for face in std::iter::once(font).chain(FONTS) {
            let wide: Vec<u16> = face.encode_utf16().chain(Some(0)).collect();
            let f = CreateFontW(
                -px,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_TT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                PCWSTR(wide.as_ptr()),
            );
            let old = SelectObject(dc, f.into());
            let mut got = [0u16; 64];
            let n = GetTextFaceW(dc, Some(&mut got)) as usize;
            let name = String::from_utf16_lossy(&got[..n.saturating_sub(1).min(63)]);
            if name.eq_ignore_ascii_case(face) {
                chosen = Some((f, old));
                break;
            }
            SelectObject(dc, old);
            let _ = DeleteObject(f.into());
        }
        let (f, old) = chosen?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
        let (w, h) = (sz.cx as usize + 2 * pad, sz.cy as usize + 2 * pad);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old_bmp = SelectObject(dc, bmp.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00FF_FFFF));
        let _ = TextOutW(dc, pad as i32, pad as i32, &wide);
        let raw = std::slice::from_raw_parts(bits as *const u32, w * h);
        let text: Vec<u8> = raw
            .iter()
            .map(|p| ((p >> 16) & 0xFF).max((p >> 8) & 0xFF).max(p & 0xFF) as u8)
            .collect();
        SelectObject(dc, old_bmp);
        let _ = DeleteObject(bmp.into());
        SelectObject(dc, old);
        let _ = DeleteObject(f.into());
        let _ = DeleteDC(dc);
        // Outline: the coverage dilated by 2 pixels.
        let mut halo = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut m = 0u8;
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        if dx * dx + dy * dy > 5 {
                            continue;
                        }
                        let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                        if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
                            m = m.max(text[yy as usize * w + xx as usize]);
                        }
                    }
                }
                halo[y * w + x] = m;
            }
        }
        Some(Mask { w, h, pad, text, halo })
    }
}

// ------------------------------------------------------------------ the window

fn run(tx: mpsc::Sender<Result<isize, String>>) {
    // SAFETY: a plain Win32 window and message loop on this thread.
    unsafe {
        let made = (|| -> windows::core::Result<HWND> {
            let hinst = GetModuleHandleW(None)?;
            let class = w!("FreefallOverlay");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&wc); // 0 when it already exists: fine
            let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let (cw, ch) = (
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            );
            ORIGIN[0].store(x as isize, Ordering::Relaxed);
            ORIGIN[1].store(y as isize, Ordering::Relaxed);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class,
                w!("Freefall overlay"),
                WS_POPUP,
                x,
                y,
                cw,
                ch,
                None,
                None,
                Some(hinst.into()),
                None,
            )?;
            let canvas = Canvas::new(cw, ch)?;
            CANVAS.with(|c| *c.borrow_mut() = Some(canvas));
            // Keep the drawings out of the frames Freefall sends (Windows 10 2004+).
            if !IN_CAPTURES.load(Ordering::Relaxed) {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            present(hwnd);
            SetTimer(Some(hwnd), 1, FRAME_MS, None);
            Ok(hwnd)
        })();
        match made {
            Ok(hwnd) => {
                let _ = tx.send(Ok(hwnd.0 as isize));
            }
            Err(e) => {
                let _ = tx.send(Err(format!("overlay window: {e}")));
                return;
            }
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        CANVAS.with(|c| *c.borrow_mut() = None);
    }
}

/// Push the canvas to the screen.
fn present(hwnd: HWND) {
    CANVAS.with(|c| {
        let c = c.borrow();
        let Some(c) = c.as_ref() else { return };
        let dst = POINT {
            x: ORIGIN[0].load(Ordering::Relaxed) as i32,
            y: ORIGIN[1].load(Ordering::Relaxed) as i32,
        };
        let size = SIZE { cx: c.w, cy: c.h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: our own layered window and a memory DC holding the canvas.
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst),
                Some(&size),
                Some(c.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    });
}

/// Draw every item as it looks now, then show it.
fn frame(hwnd: HWND) {
    let (pen, font, px) =
        style()
            .lock()
            .map(|s| (s.pen, s.font.clone(), s.size))
            .unwrap_or((None, FONTS[0].into(), 34));
    let (ox, oy) = (
        ORIGIN[0].load(Ordering::Relaxed) as f32,
        ORIGIN[1].load(Ordering::Relaxed) as f32,
    );
    static IDLE: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let now = Instant::now();
        let quiet = items().lock().is_ok_and(|v| v.is_empty())
            && AGENT
                .lock()
                .is_ok_and(|a| a.until.is_none_or(|u| u + Duration::from_millis(100) < now));
        let Ok(mut last) = IDLE.lock() else { return };
        if quiet && last.is_some_and(|t| t.elapsed() < Duration::from_millis(700)) {
            return;
        }
        *last = Some(now);
        // Other topmost windows may have opened since: stay above them.
        if quiet {
            // SAFETY: reorders our own window only.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
    let mut agent = false;
    let mut pill = false;
    let drawing = {
        let Ok(mut v) = items().lock() else { return };
        v.retain(|i| i.born.elapsed().as_secs_f32() < i.plan.total_s + ink::HOLD_S + ink::FADE_S);
        CANVAS.with(|c| {
            let mut c = c.borrow_mut();
            let Some(c) = c.as_mut() else { return };
            c.clear();
            pill = draw_active(c, ox, oy);
            agent = draw_agent(c, ox, oy);
            for item in v.iter_mut() {
                let t = item.born.elapsed().as_secs_f32();
                let op = ink::opacity(&item.plan, t);
                for s in &item.plan.strokes {
                    c.stroke(s, ink::progress(s.start_s, s.dur_s, t), op, ox, oy, pen);
                }
                if let Some(l) = &item.plan.label {
                    if t >= l.start_s {
                        if item.mask.is_none() {
                            item.mask = make_mask(&l.text, &font, px);
                        }
                        if let Some(m) = &item.mask {
                            let reveal = ((t - l.start_s) / l.dur_s.max(0.01)).clamp(0.0, 1.0);
                            c.text(m, l.x - ox, l.y - oy, reveal, op);
                        }
                    }
                }
            }
        });
        !v.is_empty() || agent || pill
    };
    // Show a frame while something is on screen, and one more when it is gone.
    if drawing || WAS_DRAWING.swap(drawing, Ordering::Relaxed) {
        WAS_DRAWING.store(drawing, Ordering::Relaxed);
        present(hwnd);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_SHAPES | WM_TIMER => {
            frame(hwnd);
            LRESULT(0)
        }
        // Never hit by the mouse, whatever the style says.
        WM_NCHITTEST => LRESULT(-1), // HTTRANSPARENT
        WM_CLOSE => {
            // SAFETY: ends this thread's message loop.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: default handling for everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
