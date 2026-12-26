//! Grayscale pictures and the resampling the networks need: an area average
//! like OpenCV's INTER_AREA when shrinking, bilinear when enlarging; pixels
//! outside the picture repeat the edge (like getRectSubPix).

/// An 8-bit grayscale picture, rows top to bottom.
#[derive(Clone, Debug)]
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// A rectangle in pixels (x, y = top left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn centre(&self) -> (f32, f32) {
        (self.x + 0.5 * self.w, self.y + 0.5 * self.h)
    }

    pub fn area(&self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    /// Intersection over union (0 = apart, 1 = the same).
    pub fn iou(&self, o: &Rect) -> f32 {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        let i = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
        let u = self.area() + o.area() - i;
        if u > 0.0 {
            i / u
        } else {
            0.0
        }
    }
}

impl Gray {
    pub fn new(width: usize, height: usize, pixels: Vec<u8>) -> Gray {
        assert_eq!(pixels.len(), width * height);
        Gray { width, height, pixels }
    }

    /// Left and right swapped.
    pub fn mirrored(&self) -> Gray {
        let mut pixels = self.pixels.clone();
        for row in pixels.chunks_mut(self.width) {
            row.reverse();
        }
        Gray { pixels, ..*self }
    }

    /// Reads a binary PGM (P5, 8 bit).
    pub fn from_pgm(data: &[u8]) -> Option<Gray> {
        let mut fields = Vec::new();
        let mut i = 0;
        while fields.len() < 4 && i < data.len() {
            while i < data.len() && data[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < data.len() && data[i] == b'#' {
                while i < data.len() && data[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            let start = i;
            while i < data.len() && !data[i].is_ascii_whitespace() {
                i += 1;
            }
            fields.push(std::str::from_utf8(&data[start..i]).ok()?.to_string());
        }
        if fields.len() < 4 || fields[0] != "P5" || fields[3] != "255" {
            return None;
        }
        let (w, h): (usize, usize) = (fields[1].parse().ok()?, fields[2].parse().ok()?);
        let body = data.get(i + 1..i + 1 + w * h)?;
        Some(Gray::new(w, h, body.to_vec()))
    }

    /// The region `r` (fractional pixels; outside the picture the edge
    /// repeats) resampled to `ow` × `oh`, values 0..255.
    pub fn resample(&self, r: Rect, ow: usize, oh: usize) -> Vec<f32> {
        let xt = taps(r.x as f64, r.w as f64, ow, self.width);
        let yt = taps(r.y as f64, r.h as f64, oh, self.height);
        // horizontal pass, only for the rows that are used
        let mut rows: Vec<Option<Vec<f32>>> = vec![None; self.height];
        for t in &yt {
            for &(sy, _) in t {
                if rows[sy].is_none() {
                    let src = &self.pixels[sy * self.width..(sy + 1) * self.width];
                    rows[sy] = Some(xt.iter().map(|tx| tx.iter().map(|&(sx, w)| w * src[sx] as f32).sum()).collect());
                }
            }
        }
        let mut out = vec![0.0f32; ow * oh];
        for (oy, t) in yt.iter().enumerate() {
            let dst = &mut out[oy * ow..(oy + 1) * ow];
            for &(sy, w) in t {
                let row = rows[sy].as_ref().unwrap();
                for (d, s) in dst.iter_mut().zip(row) {
                    *d += w * s;
                }
            }
        }
        out
    }
}

/// Source pixels and weights for each of `n` output pixels covering
/// [start, start + len) of a line of `size` pixels.
fn taps(start: f64, len: f64, n: usize, size: usize) -> Vec<Vec<(usize, f32)>> {
    let step = len / n as f64;
    let last = size as isize - 1;
    let clamp = |i: isize| i.clamp(0, last) as usize;
    (0..n)
        .map(|o| {
            if step >= 1.0 {
                // area: every source pixel by how much of it is covered
                let a = start + o as f64 * step;
                let b = a + step;
                let mut t = Vec::new();
                let mut i = a.floor() as isize;
                while (i as f64) < b {
                    let cover = (b.min(i as f64 + 1.0) - a.max(i as f64)) / step;
                    if cover > 1e-9 {
                        t.push((clamp(i), cover as f32));
                    }
                    i += 1;
                }
                t
            } else {
                // enlarging: bilinear between the two nearest pixels
                let c = start + (o as f64 + 0.5) * step - 0.5;
                let i = c.floor();
                let f = (c - i) as f32;
                vec![(clamp(i as isize), 1.0 - f), (clamp(i as isize + 1), f)]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halving_averages_pairs() {
        let img = Gray::new(4, 2, vec![0, 100, 200, 50, 10, 110, 210, 60]);
        let out = img.resample(Rect { x: 0.0, y: 0.0, w: 4.0, h: 2.0 }, 2, 1);
        assert_eq!(out, vec![55.0, 130.0]);
    }

    #[test]
    fn outside_repeats_the_edge() {
        let img = Gray::new(2, 1, vec![10, 20]);
        let out = img.resample(Rect { x: -2.0, y: 0.0, w: 6.0, h: 1.0 }, 6, 1);
        assert_eq!(out, vec![10.0, 10.0, 10.0, 20.0, 20.0, 20.0]);
    }

    #[test]
    fn fractional_area_and_enlarging() {
        let img = Gray::new(3, 1, vec![0, 30, 60]);
        // 3 pixels into 2: 1.5 pixels each
        let out = img.resample(Rect { x: 0.0, y: 0.0, w: 3.0, h: 1.0 }, 2, 1);
        assert!((out[0] - 10.0).abs() < 1e-4 && (out[1] - 50.0).abs() < 1e-4, "{out:?}");
        // enlarging keeps a ramp a ramp
        let up = img.resample(Rect { x: 0.0, y: 0.0, w: 3.0, h: 1.0 }, 6, 1);
        assert!(up.windows(2).all(|w| w[1] >= w[0]), "{up:?}");
    }

    #[test]
    fn iou_and_pgm() {
        let a = Rect { x: 0.0, y: 0.0, w: 2.0, h: 2.0 };
        let b = Rect { x: 1.0, y: 0.0, w: 2.0, h: 2.0 };
        assert!((a.iou(&b) - 1.0 / 3.0).abs() < 1e-6);
        let g = Gray::from_pgm(b"P5\n# note\n2 1\n255\n\x05\x07").unwrap();
        assert_eq!((g.width, g.height, g.pixels.clone()), (2, 1, vec![5, 7]));
        assert_eq!(g.mirrored().pixels, vec![7, 5]);
    }
}
