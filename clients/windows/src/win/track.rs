//! Finds a colored target in a window, for `click X Y xN #rrggbb`.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDC, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, GetWindowThreadProcessId, WindowFromPoint};

fn close(pixel: u32, color: u32) -> bool {
    let diff = |s: u32| ((pixel >> s) & 255).abs_diff((color >> s) & 255);
    diff(0) + diff(8) + diff(16) < 120
}

/// The screen pixels inside a window's rectangle, with the rectangle's origin.
fn read(window: HWND) -> Option<(crate::frame::Bgra, i32, i32)> {
    let mut r = RECT::default();
    // SAFETY: valid out pointer.
    unsafe { GetWindowRect(window, &mut r) }.ok()?;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = None;
    // SAFETY: the DIB is w*h 32-bit pixels, copied while it is alive; every
    // handle created here is released before returning.
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let mut bits = std::ptr::null_mut();
        if let Ok(bitmap) = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bitmap.into());
            if BitBlt(dc, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY).is_ok() && !bits.is_null() {
                let mut px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
                for p in px.chunks_exact_mut(4) {
                    p[3] = 255; // GDI leaves alpha at 0
                }
                data = Some(px);
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
    }
    let image = crate::frame::Bgra {
        width: w as u32,
        height: h as u32,
        data: data?,
    };
    Some((image, r.left, r.top))
}

/// A popup that Windows.Graphics.Capture refuses, read from the screen.
pub fn popup_image(window: HWND) -> Option<crate::frame::Bgra> {
    let (image, left, top) = read(window)?;
    let center = POINT {
        x: left + image.width as i32 / 2,
        y: top + image.height as i32 / 2,
    };
    let pid = |w: HWND| {
        let mut id = 0;
        // SAFETY: a valid out pointer; a dead handle leaves 0.
        unsafe { GetWindowThreadProcessId(w, Some(&mut id)) };
        id
    };
    // Only when the app's own pixels are what is on top there.
    // SAFETY: a plain query.
    let top_owner = pid(unsafe { WindowFromPoint(center) });
    (top_owner != 0 && top_owner == pid(window)).then_some(image)
}

/// The center of the patch of `color` nearest to `near`, in screen pixels.
pub fn find(window: HWND, color: u32, near: (i32, i32)) -> Option<(i32, i32)> {
    let (image, left, top) = read(window)?;
    let (w, h) = (image.width as usize, image.height as usize);
    let mut hits: Vec<(i32, i32)> = Vec::new();
    for y in (0..h).step_by(4) {
        for x in (0..w).step_by(4) {
            let p = &image.data[(y * w + x) * 4..][..3];
            if close(u32::from_le_bytes([p[0], p[1], p[2], 0]), color) {
                hits.push((x as i32 + left, y as i32 + top));
            }
        }
    }
    let d2 = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).pow(2) + (a.1 - b.1).pow(2);
    let seed = *hits.iter().min_by_key(|&&p| d2(p, near))?;
    let mut center = seed;
    for _ in 0..3 {
        let patch: Vec<_> = hits.iter().filter(|&&p| d2(p, center) < 90 * 90).collect();
        if patch.len() < 4 {
            return None;
        }
        let n = patch.len() as i32;
        center = (
            patch.iter().map(|p| p.0).sum::<i32>() / n,
            patch.iter().map(|p| p.1).sum::<i32>() / n,
        );
    }
    Some(center)
}
