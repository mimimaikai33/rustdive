//! Coordinate space.
//!
//! Rule: `Rect` **always** holds physical pixels. Logical points only appear at
//! the edges — when reading from the Accessibility API (which hands out points)
//! and when injecting events. This is exactly where the 2x trap sits: a Retina
//! Mac reports 3024x1964 pixels, but the AX API talks about 1512x982 points.
//! Mix the two and every click lands off by a factor of two.

use serde::{Deserialize, Serialize};

/// A point in physical pixels, origin top left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Pixels per point. 2.0 on a Retina display, 1.0 on an external 1x monitor.
/// Differs per display — never cache it globally.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Scale {
    pub factor: f64,
}

impl Scale {
    pub fn new(factor: f64) -> Self {
        Self {
            factor: factor.max(0.1),
        }
    }

    pub const fn one() -> Self {
        Self { factor: 1.0 }
    }
}

impl Default for Scale {
    fn default() -> Self {
        Self::one()
    }
}

/// Rectangle in physical pixels, origin top left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    /// Physical pixels -> logical points.
    pub fn to_logical(&self, scale: Scale) -> Rect {
        let f = scale.factor;
        Rect {
            x: self.x / f,
            y: self.y / f,
            w: self.w / f,
            h: self.h / f,
        }
    }

    /// Logical points -> physical pixels.
    pub fn from_logical(&self, scale: Scale) -> Rect {
        let f = scale.factor;
        Rect {
            x: self.x * f,
            y: self.y * f,
            w: self.w * f,
            h: self.h * f,
        }
    }

    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn area(&self) -> f64 {
        (self.w.max(0.0)) * (self.h.max(0.0))
    }

    /// For the hash: rounded to whole numbers, so sub-pixel noise from the
    /// window server does not change the hash on every frame.
    pub fn quantized(&self) -> [i64; 4] {
        [
            self.x.round() as i64,
            self.y.round() as i64,
            self.w.round() as i64,
            self.h.round() as i64,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retina_roundtrip_is_lossless() {
        let physical = Rect::new(120.0, 64.0, 240.0, 48.0);
        let scale = Scale::new(2.0);
        let logical = physical.to_logical(scale);
        assert_eq!(logical, Rect::new(60.0, 32.0, 120.0, 24.0));
        assert_eq!(logical.from_logical(scale), physical);
    }

    #[test]
    fn center_is_in_the_middle() {
        let r = Rect::new(100.0, 200.0, 40.0, 20.0);
        assert_eq!(r.center(), Point::new(120.0, 210.0));
    }

    #[test]
    fn quantization_rounds_away_subpixels() {
        let r = Rect::new(10.4, 10.6, 100.2, 99.8);
        assert_eq!(r.quantized(), [10, 11, 100, 100]);
    }

    #[test]
    fn scale_clamps_zero_away() {
        assert_eq!(Scale::new(0.0).factor, 0.1);
    }
}
