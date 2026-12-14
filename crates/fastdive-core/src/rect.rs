//! Koordinatenraum.
//!
//! Regel: `Rect` haelt **immer** physische Pixel. Logische Punkte entstehen
//! nur an den Raendern — beim Lesen aus der Accessibility-API (die Points
//! liefert) und beim Injizieren von Events. Genau hier liegt die 2x-Falle:
//! ein Retina-Mac meldet 3024x1964 Pixel, die AX-API redet aber von
//! 1512x982 Punkten. Wer beides mischt, klickt um Faktor zwei daneben.

use serde::{Deserialize, Serialize};

/// Ein Punkt in physischen Pixeln, Ursprung oben links.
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

/// Pixel pro Punkt. 2.0 auf einem Retina-Display, 1.0 auf einem externen
/// 1x-Monitor. Pro Display unterschiedlich — nie global zwischenspeichern.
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

/// Rechteck in physischen Pixeln, Ursprung oben links.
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

    /// Physikalische Pixel -> logische Punkte.
    pub fn to_logical(&self, scale: Scale) -> Rect {
        let f = scale.factor;
        Rect {
            x: self.x / f,
            y: self.y / f,
            w: self.w / f,
            h: self.h / f,
        }
    }

    /// Logische Punkte -> physikalische Pixel.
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

    /// Fuer den Hash: ganzzahlig gerundet, damit Subpixel-Rauschen der
    /// Window-Server den Hash nicht bei jedem Frame aendert.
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
    fn retina_roundtrip_ist_verlustfrei() {
        let physical = Rect::new(120.0, 64.0, 240.0, 48.0);
        let scale = Scale::new(2.0);
        let logical = physical.to_logical(scale);
        assert_eq!(logical, Rect::new(60.0, 32.0, 120.0, 24.0));
        assert_eq!(logical.from_logical(scale), physical);
    }

    #[test]
    fn center_liegt_in_der_mitte() {
        let r = Rect::new(100.0, 200.0, 40.0, 20.0);
        assert_eq!(r.center(), Point::new(120.0, 210.0));
    }

    #[test]
    fn quantisierung_rundet_subpixel_weg() {
        let r = Rect::new(10.4, 10.6, 100.2, 99.8);
        assert_eq!(r.quantized(), [10, 11, 100, 100]);
    }

    #[test]
    fn scale_klemmt_null_weg() {
        assert_eq!(Scale::new(0.0).factor, 0.1);
    }
}
