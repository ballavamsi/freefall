//! Drawing on screen: a parsed [`Draw`] line mapped from frame pixels to
//! global points, ready for an OS overlay. Pure and tested on any OS; the
//! overlay window itself is per platform (`backend::Overlay`).

use crate::lines::Draw;
use crate::plan::Mapping;

/// What an overlay draws, in global points (physical pixels on Windows).
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Circle {
        x: f64,
        y: f64,
        r: f64,
        label: Option<String>,
    },
    Arrow {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        label: Option<String>,
    },
    /// `marker`: a highlighter scribble instead of an outline.
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        marker: bool,
        label: Option<String>,
    },
    /// A marker where the user should look or click, with an optional label.
    Point { x: f64, y: f64, label: Option<String> },
    /// Written text, no shape.
    Text { x: f64, y: f64, text: String },
}

/// `None` for `clear`, which is not a shape. Points must lie inside the frame
/// (`bad_command` otherwise, as for a click); sizes are scaled to the screen.
pub fn to_shape(d: &Draw, m: &Mapping) -> Result<Option<Shape>, String> {
    let sx = m.region[2] / m.frame[0].max(1) as f64;
    let sy = m.region[3] / m.frame[1].max(1) as f64;
    Ok(Some(match d {
        Draw::Clear => return Ok(None),
        Draw::Circle { x, y, r, label } => {
            let (gx, gy) = m.to_global(*x, *y)?;
            Shape::Circle {
                x: gx,
                y: gy,
                r: *r as f64 * sx.min(sy),
                label: label.clone(),
            }
        }
        Draw::Arrow { x1, y1, x2, y2, label } => {
            let (a, b) = m.to_global(*x1, *y1)?;
            let (c, d) = m.to_global(*x2, *y2)?;
            Shape::Arrow {
                x1: a,
                y1: b,
                x2: c,
                y2: d,
                label: label.clone(),
            }
        }
        Draw::Box {
            x,
            y,
            w,
            h,
            marker,
            label,
        } => {
            let (gx, gy) = m.to_global(*x, *y)?;
            Shape::Rect {
                x: gx - 0.5 * sx,
                y: gy - 0.5 * sy,
                w: *w as f64 * sx,
                h: *h as f64 * sy,
                marker: *marker,
                label: label.clone(),
            }
        }
        Draw::Text { x, y, text } => {
            let (gx, gy) = m.to_global(*x, *y)?;
            Shape::Text {
                x: gx,
                y: gy,
                text: text.clone(),
            }
        }
        Draw::Point { x, y, label } => {
            let (gx, gy) = m.to_global(*x, *y)?;
            Shape::Point {
                x: gx,
                y: gy,
                label: label.clone(),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Mapping = Mapping {
        region: [100.0, 50.0, 640.0, 400.0],
        frame: [1280, 800],
    };

    #[test]
    fn points_and_sizes_scale_to_the_screen() {
        let c = to_shape(
            &Draw::Circle {
                x: 640,
                y: 400,
                r: 100,
                label: None,
            },
            &M,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            c,
            Shape::Circle {
                x: 100.0 + 640.5 * 0.5,
                y: 50.0 + 400.5 * 0.5,
                r: 50.0,
                label: None
            }
        );
        let r = to_shape(
            &Draw::Box {
                x: 0,
                y: 0,
                w: 200,
                h: 100,
                marker: false,
                label: Some("here".into()),
            },
            &M,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            r,
            Shape::Rect {
                x: 100.0,
                y: 50.0,
                w: 100.0,
                h: 50.0,
                marker: false,
                label: Some("here".into())
            }
        );
    }

    #[test]
    fn clear_is_not_a_shape_and_outside_points_are_refused() {
        assert_eq!(to_shape(&Draw::Clear, &M).unwrap(), None);
        assert!(
            to_shape(
                &Draw::Point {
                    x: 1280,
                    y: 0,
                    label: None
                },
                &M
            )
            .is_err()
        );
        assert!(
            to_shape(
                &Draw::Arrow {
                    x1: 0,
                    y1: 0,
                    x2: -1,
                    y2: 5,
                    label: None
                },
                &M
            )
            .is_err()
        );
    }
}
