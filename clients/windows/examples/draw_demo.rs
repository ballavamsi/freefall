//! Shows the hand-drawn overlay on this screen: a circle, an arrow, a box, a
//! highlighter stroke and a pointer, each drawn stroke by stroke with a
//! handwritten label. Draws nothing else and touches no other window.
//!
//! `cargo run --release --example draw_demo -- [SECONDS] [--font NAME] [--visible-to-screenshots]`

#[cfg(not(windows))]
fn main() {
    eprintln!("the overlay is Windows only");
}

#[cfg(windows)]
fn main() {
    use freefall_client_core::backend::Overlay;
    use freefall_client_core::draw::Shape;
    use freefall_windows::win::{self, overlay::WinOverlay};

    let args: Vec<String> = std::env::args().skip(1).collect();
    win::init().expect("init");
    let mut o = WinOverlay::with_capture(args.iter().any(|a| a == "--visible-to-screenshots")).expect("overlay");
    if let Some(i) = args.iter().position(|a| a == "--font") {
        o.set_style("font", args.get(i + 1).map_or("", |s| s)).ok();
    }
    // `--circle X Y R "label"`: just circle one spot (real screen pixels) and wait.
    if let Some(i) = args.iter().position(|a| a == "--circle") {
        let n = |k: usize| {
            args.get(i + k)
                .and_then(|v| v.parse::<f64>().ok())
                .expect("--circle X Y R [label]")
        };
        let label = args.get(i + 4).cloned();
        o.show(Shape::Circle {
            x: n(1),
            y: n(2),
            r: n(3),
            label,
        })
        .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(9));
        return;
    }
    // `--cursor`: show the agent pointer where the mouse is for 4 s (use with --visible-to-screenshots).
    if args.iter().any(|a| a == "--cursor") {
        for _ in 0..40 {
            freefall_windows::win::overlay::agent_active(false);
            o.show(Shape::Point {
                x: -500.0,
                y: -500.0,
                label: None,
            })
            .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        return;
    }
    let l = |s: &str| Some(s.to_string());
    let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    o.show(Shape::Circle {
        x: 400.0,
        y: 300.0,
        r: 90.0,
        label: l("Look here first"),
    })
    .unwrap();
    pause(1500);
    o.show(Shape::Arrow {
        x1: 900.0,
        y1: 200.0,
        x2: 620.0,
        y2: 330.0,
        label: l("Then go this way"),
    })
    .unwrap();
    pause(1500);
    o.show(Shape::Rect {
        x: 300.0,
        y: 520.0,
        w: 420.0,
        h: 90.0,
        marker: false,
        label: l("Type the name in this box"),
    })
    .unwrap();
    pause(1800);
    o.show(Shape::Rect {
        x: 300.0,
        y: 700.0,
        w: 520.0,
        h: 46.0,
        marker: true,
        label: l("Highlighted"),
    })
    .unwrap();
    pause(1500);
    o.show(Shape::Point {
        x: 1000.0,
        y: 500.0,
        label: l("Click this"),
    })
    .unwrap();
    let secs: u64 = args.iter().find_map(|a| a.parse().ok()).unwrap_or(9);
    std::thread::sleep(std::time::Duration::from_secs(secs));
}
