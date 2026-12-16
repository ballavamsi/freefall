//! Hand-drawn ink: turns a [`Shape`] into pen strokes that look drawn by a
//! person, not a program. Circles wobble and overshoot where they close,
//! box edges bow and run past the corners, arrows curve, a highlight is a
//! translucent marker scribble, and every stroke tapers like a pen with
//! pressure. Each stroke has a start time and a duration, so an overlay can
//! reveal the drawing in real time. Pure, deterministic for a seed, tested on
//! any OS; the overlay only rasterizes what is planned here.

use std::f32::consts::{PI, TAU};

use crate::draw::Shape;

/// 0xRRGGBB.
pub const PEN_RED: u32 = 0xE5_2F_2F;
pub const MARKER_YELLOW: u32 = 0xFF_D8_3A;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pen {
    /// Opaque pen line.
    Pen,
    /// Wide translucent highlighter.
    Marker,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub pts: Vec<(f32, f32)>,
    /// Pen width in pixels at full pressure.
    pub width: f32,
    pub pen: Pen,
    pub color: u32,
    /// Seconds after the drawing starts.
    pub start_s: f32,
    pub dur_s: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    /// Top-left of the text, global pixels.
    pub x: f32,
    pub y: f32,
    pub text: String,
    pub start_s: f32,
    pub dur_s: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plan {
    pub strokes: Vec<Stroke>,
    pub label: Option<Label>,
    /// When the last stroke and the label are done.
    pub total_s: f32,
}

/// How long a finished drawing stays before it fades, and how long the fade takes.
pub const HOLD_S: f32 = 15.0;
pub const FADE_S: f32 = 1.5;

/// 1.0 while drawing and holding, then down to 0.0 over [`FADE_S`].
pub fn opacity(plan: &Plan, t: f32) -> f32 {
    let fade_start = plan.total_s + HOLD_S;
    (1.0 - (t - fade_start) / FADE_S).clamp(0.0, 1.0)
}

/// Fraction of a stroke (or label) drawn at time `t`, eased like a hand: slow
/// start, quick middle, slow finish.
pub fn progress(start_s: f32, dur_s: f32, t: f32) -> f32 {
    let p = ((t - start_s) / dur_s.max(0.01)).clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

/// Pressure along a stroke: light at the ends, firm in the middle.
pub fn pressure(t: f32) -> f32 {
    0.62 + 0.38 * (PI * t.clamp(0.0, 1.0)).sin()
}

// ---------------------------------------------------------------- randomness

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Uniform in [-1, 1).
    fn s(&mut self) -> f32 {
        self.f() * 2.0 - 1.0
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f()
    }
}

/// Smooth, slowly varying noise in about [-1, 1]: a few sines of random
/// frequency and phase. This is the shake of a hand, not jitter.
struct Wobble {
    parts: [(f32, f32, f32); 3],
}

impl Wobble {
    fn new(rng: &mut Rng) -> Self {
        let mut parts = [(0.0, 0.0, 0.0); 3];
        for (i, p) in parts.iter_mut().enumerate() {
            *p = (
                rng.range(0.6, 1.6) * (i as f32 + 1.0),
                rng.range(0.0, TAU),
                1.0 / (i as f32 + 1.4),
            );
        }
        Wobble { parts }
    }
    fn at(&self, t: f32) -> f32 {
        let sum: f32 = self.parts.iter().map(|(f, ph, a)| a * (TAU * f * t + ph).sin()).sum();
        sum / 1.6
    }
}

// ------------------------------------------------------------------ geometry

fn length(pts: &[(f32, f32)]) -> f32 {
    pts.windows(2)
        .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
        .sum()
}

/// Pen speed, pixels per second: quick for big strokes, never instant.
fn timed(pts: Vec<(f32, f32)>, width: f32, pen: Pen, color: u32, start_s: f32, rng: &mut Rng) -> Stroke {
    let speed = rng.range(900.0, 1300.0) * if pen == Pen::Marker { 1.5 } else { 1.0 };
    let dur_s = (length(&pts) / speed).clamp(0.22, 2.4);
    Stroke {
        pts,
        width,
        pen,
        color,
        start_s,
        dur_s,
    }
}

fn push(strokes: &mut Vec<Stroke>, s: Stroke, gap_s: f32, cursor: &mut f32) {
    *cursor = s.start_s + s.dur_s + gap_s;
    strokes.push(s);
}

fn circle(cx: f32, cy: f32, r: f32, rng: &mut Rng, start: f32, strokes: &mut Vec<Stroke>, cursor: &mut f32) {
    let w = Wobble::new(rng);
    let a0 = rng.range(0.0, TAU);
    let dir = if rng.f() < 0.8 { -1.0 } else { 1.0 }; // most people go counter-clockwise
    let turns = rng.range(1.03, 1.10);
    let squash = rng.range(-0.08, 0.08);
    let tilt = rng.range(0.0, PI);
    let drift = rng.range(0.03, 0.09) * if rng.f() < 0.5 { 1.0 } else { -1.0 };
    let (jx, jy) = (rng.s() * r * 0.04, rng.s() * r * 0.04);
    let n = ((TAU * r * turns / 3.0) as usize).clamp(32, 400);
    let pts = (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let th = a0 + dir * t * turns * TAU;
            let rad = r * (1.0 + 0.045 * w.at(t) + drift * (t - 0.5));
            let (ex, ey) = (rad * (1.0 + squash), rad * (1.0 - squash));
            let (x, y) = (ex * th.cos(), ey * th.sin());
            (
                cx + jx + x * tilt.cos() - y * tilt.sin(),
                cy + jy + x * tilt.sin() + y * tilt.cos(),
            )
        })
        .collect();
    let width = rng.range(4.2, 5.4);
    push(strokes, timed(pts, width, Pen::Pen, PEN_RED, start, rng), 0.0, cursor);
}

/// One bowed, slightly shaky line from `a` to `b`, running a little past `b`.
fn edge(a: (f32, f32), b: (f32, f32), rng: &mut Rng, overshoot: bool) -> Vec<(f32, f32)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let (ux, uy) = (dx / len, dy / len);
    let (nx, ny) = (-uy, ux);
    let over = if overshoot {
        rng.range(5.0, 14.0).min(len * 0.2)
    } else {
        0.0
    };
    let back = rng.range(0.0, 5.0).min(len * 0.1);
    let bow = rng.s() * (len * 0.025).clamp(1.5, 9.0);
    let w = Wobble::new(rng);
    let total = len + over + back;
    let n = ((total / 3.0) as usize).clamp(8, 300);
    (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let along = -back + t * total;
            let off = bow * (PI * (along / len).clamp(0.0, 1.0)).sin() + 1.6 * w.at(t);
            (a.0 + ux * along + nx * off, a.1 + uy * along + ny * off)
        })
        .collect()
}

fn rect(area: [f32; 4], rng: &mut Rng, start: f32, strokes: &mut Vec<Stroke>, cursor: &mut f32) {
    let [x, y, w, h] = area;
    let c = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    let width = rng.range(3.8, 5.0);
    let first = (rng.f() * 4.0) as usize % 4; // people start at any corner
    let mut at = start;
    for k in 0..4 {
        let i = (first + k) % 4;
        let pts = edge(c[i], c[(i + 1) % 4], rng, true);
        let s = timed(pts, width, Pen::Pen, PEN_RED, at, rng);
        push(strokes, s, rng.range(0.05, 0.14), &mut at);
    }
    *cursor = at;
}

/// A highlighter scribbled back and forth across the area.
fn marker(area: [f32; 4], rng: &mut Rng, start: f32, strokes: &mut Vec<Stroke>, cursor: &mut f32) {
    let [x, y, w, h] = area;
    let pen_w = (h * 0.75).clamp(14.0, 34.0);
    let rows = ((h / (pen_w * 0.7)).ceil() as usize).clamp(1, 12);
    let wob = Wobble::new(rng);
    let mut pts = Vec::new();
    for r in 0..rows {
        let yy = y + (r as f32 + 0.5) * h / rows as f32;
        let (from, to) = if r % 2 == 0 {
            (x - 6.0, x + w + 6.0)
        } else {
            (x + w + 6.0, x - 6.0)
        };
        let steps = ((w / 6.0) as usize).max(6);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let px = from + (to - from) * t;
            pts.push((px, yy + 2.5 * wob.at((r as f32 + t) / rows as f32) + rng.s() * 0.6));
        }
    }
    let s = timed(pts, pen_w, Pen::Marker, MARKER_YELLOW, start, rng);
    push(strokes, s, 0.0, cursor);
}

fn arrow(a: (f32, f32), b: (f32, f32), rng: &mut Rng, start: f32, strokes: &mut Vec<Stroke>, cursor: &mut f32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let (nx, ny) = (-dy / len, dx / len);
    let bow = rng.s() * len * 0.14;
    let ctl = ((a.0 + b.0) / 2.0 + nx * bow, (a.1 + b.1) / 2.0 + ny * bow);
    let w = Wobble::new(rng);
    let n = ((len / 3.0) as usize).clamp(10, 300);
    let at = |t: f32| {
        let (u, v) = (1.0 - t, t);
        let j = 1.8 * w.at(t);
        (
            u * u * a.0 + 2.0 * u * v * ctl.0 + v * v * b.0 + nx * j,
            u * u * a.1 + 2.0 * u * v * ctl.1 + v * v * b.1 + ny * j,
        )
    };
    let pts: Vec<_> = (0..=n).map(|i| at(i as f32 / n as f32)).collect();
    let (tx, ty) = (b.0 - ctl.0, b.1 - ctl.1);
    let tl = (tx * tx + ty * ty).sqrt().max(1.0);
    let ang = ty.atan2(tx);
    let _ = tl;
    let width = rng.range(4.2, 5.2);
    let mut at_s = start;
    push(
        strokes,
        timed(pts, width, Pen::Pen, PEN_RED, start, rng),
        rng.range(0.05, 0.12),
        &mut at_s,
    );
    // Two head strokes, each a little different, drawn one after the other.
    for side in [-1.0f32, 1.0] {
        let hl = rng.range(18.0, 28.0);
        let ha = ang + PI + side * rng.range(0.40, 0.62);
        let m = 8;
        let hp: Vec<_> = (0..=m)
            .map(|i| {
                let t = i as f32 / m as f32;
                let curl = 2.0 * (PI * t).sin() * side;
                (
                    b.0 + (hl * t) * ha.cos() - curl * ha.sin(),
                    b.1 + (hl * t) * ha.sin() + curl * ha.cos(),
                )
            })
            .collect();
        push(strokes, timed(hp, width, Pen::Pen, PEN_RED, at_s, rng), 0.04, &mut at_s);
    }
    *cursor = at_s;
}

fn label(x: f32, y: f32, text: &str, cursor: f32) -> Label {
    let dur_s = (text.chars().count() as f32 * 0.04).clamp(0.3, 2.0);
    Label {
        x,
        y,
        text: text.to_string(),
        start_s: cursor + 0.08,
        dur_s,
    }
}

/// Plan the strokes for `shape`. The same `seed` always gives the same
/// drawing; the overlay uses a new seed per drawing so none repeats.
pub fn plan(shape: &Shape, seed: u64) -> Plan {
    let mut rng = Rng::new(seed);
    let mut strokes = Vec::new();
    let mut cursor = 0.0;
    let text: Option<(f32, f32, &String)> = match shape {
        Shape::Circle { x, y, r, label } => {
            let (x, y, r) = (*x as f32, *y as f32, *r as f32);
            circle(x, y, r, &mut rng, 0.0, &mut strokes, &mut cursor);
            label.as_ref().map(|l| (x - r, y + r + 12.0, l))
        }
        Shape::Rect {
            x,
            y,
            w,
            h,
            marker: false,
            label,
        } => {
            let (x, y, w, h) = (*x as f32, *y as f32, *w as f32, *h as f32);
            rect([x, y, w, h], &mut rng, 0.0, &mut strokes, &mut cursor);
            label.as_ref().map(|l| (x, y + h + 14.0, l))
        }
        Shape::Rect {
            x,
            y,
            w,
            h,
            marker: true,
            label,
        } => {
            let (x, y, w, h) = (*x as f32, *y as f32, *w as f32, *h as f32);
            marker([x, y, w, h], &mut rng, 0.0, &mut strokes, &mut cursor);
            label.as_ref().map(|l| (x, y + h + 14.0, l))
        }
        Shape::Arrow { x1, y1, x2, y2, label } => {
            let (a, b) = ((*x1 as f32, *y1 as f32), (*x2 as f32, *y2 as f32));
            arrow(a, b, &mut rng, 0.0, &mut strokes, &mut cursor);
            label.as_ref().map(|l| (a.0 - 6.0, a.1 - 44.0, l))
        }
        Shape::Text { x, y, text } => Some((*x as f32, *y as f32, text)),
        Shape::Point { x, y, label } => {
            let (x, y) = (*x as f32, *y as f32);
            circle(x, y, rng.range(14.0, 19.0), &mut rng, 0.0, &mut strokes, &mut cursor);
            let dot = vec![(x - 1.0, y), (x + 1.0, y + 0.5)];
            let s = timed(dot, 9.0, Pen::Pen, PEN_RED, cursor, &mut rng);
            push(&mut strokes, s, 0.0, &mut cursor);
            label.as_ref().map(|l| (x + 30.0, y - 16.0, l))
        }
    };
    let label = text.map(|(x, y, t)| label_for(x, y, t, cursor));
    let total_s = label
        .as_ref()
        .map(|l| l.start_s + l.dur_s)
        .unwrap_or(cursor)
        .max(strokes.last().map(|s| s.start_s + s.dur_s).unwrap_or(0.0));
    Plan {
        strokes,
        label,
        total_s,
    }
}

fn label_for(x: f32, y: f32, text: &str, cursor: f32) -> Label {
    label(x, y, text, cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle_shape() -> Shape {
        Shape::Circle {
            x: 400.0,
            y: 300.0,
            r: 90.0,
            label: Some("look here".into()),
        }
    }

    #[test]
    fn the_same_seed_draws_the_same_thing_and_another_seed_does_not() {
        assert_eq!(plan(&circle_shape(), 7), plan(&circle_shape(), 7));
        assert_ne!(
            plan(&circle_shape(), 7).strokes[0].pts,
            plan(&circle_shape(), 8).strokes[0].pts
        );
    }

    #[test]
    fn plain_text_has_no_strokes_but_is_written() {
        let p = plan(
            &Shape::Text {
                x: 10.0,
                y: 20.0,
                text: "Click here".into(),
            },
            1,
        );
        assert!(p.strokes.is_empty());
        assert_eq!(p.label.as_ref().unwrap().text, "Click here");
        assert!(p.total_s > 0.0);
    }

    #[test]
    fn a_circle_is_not_a_perfect_circle() {
        let p = plan(&circle_shape(), 3);
        let radii: Vec<f32> = p.strokes[0]
            .pts
            .iter()
            .map(|(x, y)| ((x - 400.0).powi(2) + (y - 300.0).powi(2)).sqrt())
            .collect();
        let (lo, hi) = radii
            .iter()
            .fold((f32::MAX, f32::MIN), |(l, h), &r| (l.min(r), h.max(r)));
        assert!(hi - lo > 4.0, "radius varies by hand: {lo}..{hi}");
        assert!(lo > 60.0 && hi < 125.0, "but stays a circle: {lo}..{hi}");
        // It runs past where it started, as a hand does.
        let pts = &p.strokes[0].pts;
        let (s, e) = (pts[0], *pts.last().unwrap());
        let gap = ((s.0 - e.0).powi(2) + (s.1 - e.1).powi(2)).sqrt();
        assert!(gap < 65.0, "ends near the start: {gap}");
        assert!(length(pts) > TAU * 90.0 * 0.98, "at least one full turn");
    }

    #[test]
    fn a_box_is_four_bowed_edges_that_overshoot() {
        let p = plan(
            &Shape::Rect {
                x: 100.0,
                y: 100.0,
                w: 300.0,
                h: 120.0,
                marker: false,
                label: None,
            },
            5,
        );
        assert_eq!(p.strokes.len(), 4);
        assert!(p.strokes.iter().all(|s| s.pen == Pen::Pen));
        // Strokes follow each other in time, never together.
        for w in p.strokes.windows(2) {
            assert!(w[1].start_s >= w[0].start_s + w[0].dur_s);
        }
        let xs: Vec<f32> = p.strokes.iter().flat_map(|s| s.pts.iter().map(|p| p.0)).collect();
        assert!(
            xs.iter().cloned().fold(f32::MIN, f32::max) > 400.0,
            "runs past the corner"
        );
    }

    #[test]
    fn a_highlight_is_one_wide_translucent_marker_scribble() {
        let p = plan(
            &Shape::Rect {
                x: 50.0,
                y: 50.0,
                w: 400.0,
                h: 60.0,
                marker: true,
                label: None,
            },
            1,
        );
        assert_eq!(p.strokes.len(), 1);
        assert_eq!(p.strokes[0].pen, Pen::Marker);
        assert!(p.strokes[0].width >= 14.0);
    }

    #[test]
    fn an_arrow_has_a_curved_shaft_and_two_head_strokes() {
        let p = plan(
            &Shape::Arrow {
                x1: 0.0,
                y1: 0.0,
                x2: 300.0,
                y2: 100.0,
                label: None,
            },
            2,
        );
        assert_eq!(p.strokes.len(), 3);
        let mid = &p.strokes[0].pts[p.strokes[0].pts.len() / 2];
        let off = (mid.1 - mid.0 / 3.0).abs() / (1.0 + 1.0 / 9.0f32).sqrt();
        assert!(off > 1.0, "the shaft bows away from the straight line: {off}");
    }

    #[test]
    fn the_label_is_written_after_the_strokes_and_the_drawing_fades_later() {
        let p = plan(&circle_shape(), 4);
        let last = p.strokes.last().unwrap();
        let l = p.label.as_ref().unwrap();
        assert!(l.start_s > last.start_s + last.dur_s);
        assert!((p.total_s - (l.start_s + l.dur_s)).abs() < 1e-3);
        assert_eq!(opacity(&p, p.total_s + 1.0), 1.0);
        assert_eq!(opacity(&p, p.total_s + HOLD_S + FADE_S + 0.1), 0.0);
        let mid = opacity(&p, p.total_s + HOLD_S + FADE_S / 2.0);
        assert!(mid > 0.3 && mid < 0.7);
    }

    #[test]
    fn progress_eases_and_pressure_tapers() {
        assert_eq!(progress(1.0, 2.0, 0.5), 0.0);
        assert_eq!(progress(1.0, 2.0, 5.0), 1.0);
        let (a, b, c) = (
            progress(0.0, 1.0, 0.1),
            progress(0.0, 1.0, 0.5),
            progress(0.0, 1.0, 0.9),
        );
        assert!(a < 0.1 && (b - 0.5).abs() < 1e-3 && c > 0.9);
        assert!(pressure(0.0) < pressure(0.5) && pressure(1.0) < pressure(0.5));
    }
}
