//! The blurred shadows of glyphs: a glyph's coverage (a color glyph's
//! alpha) spread out as a Gaussian blur spreads it, with room around it
//! for what spreads, for text whose shadow is blurred.
//!
//! A Gaussian is near enough three boxes one after another, each way,
//! whose spreads (variances) add up to its own. A box of whole pixels
//! can only have some spreads, so each is one with a part of a pixel
//! more at either end, which makes its spread just a third of the
//! Gaussian's: a blur of any size then takes the same few sums a pixel,
//! and a small one is as smooth as a large.

use super::raster::GlyphImage;

/// `image` blurred with standard deviation `sigma` (physical pixels): a
/// coverage mask, three standard deviations bigger each way, past which
/// what is left of the blur is less than a step of its bytes.
pub fn blurred(image: &GlyphImage, sigma: f32) -> GlyphImage {
    let pad = (3.0 * sigma).ceil() as usize;
    let (iw, ih) = (image.width as usize, image.height as usize);
    let (w, h) = (iw + 2 * pad, ih + 2 * pad);
    let bytes = if image.color { 4 } else { 1 };
    let mut px = vec![0.0_f32; w * h];
    for y in 0..ih {
        for x in 0..iw {
            // The last byte of a pixel: its coverage, or a color one's alpha.
            let a = image.data[(y * iw + x) * bytes + bytes - 1];
            px[(y + pad) * w + x + pad] = a as f32;
        }
    }
    let spread = Spread::of(sigma);
    let mut sums = Vec::new();
    for row in px.chunks_exact_mut(w) {
        spread.thrice(row, &mut sums);
    }
    let mut column = vec![0.0; h];
    for x in 0..w {
        for (y, v) in column.iter_mut().enumerate() {
            *v = px[y * w + x];
        }
        spread.thrice(&mut column, &mut sums);
        for (y, v) in column.iter().enumerate() {
            px[y * w + x] = *v;
        }
    }
    GlyphImage {
        left: image.left - pad as i32,
        top: image.top + pad as i32,
        width: w as u32,
        height: h as u32,
        color: false,
        data: px
            .iter()
            .map(|v| v.round().clamp(0.0, 255.0) as u8)
            .collect(),
    }
}

/// One of the three boxes: `r` whole pixels either side of the one it is
/// for, and `a` of the pixel past those, all over what they add up to.
struct Spread {
    r: usize,
    a: f32,
    over: f32,
}

impl Spread {
    fn of(sigma: f32) -> Self {
        let v = sigma * sigma / 3.0;
        // The widest box of whole pixels whose spread, r(r + 1) / 3, is
        // no more than its third, and how much of the next pixel either
        // side makes it as much.
        let r = (((1.0 + 12.0 * v).sqrt() - 1.0) / 2.0).floor().max(0.0);
        let a = (2.0 * r + 1.0) * (v - r * (r + 1.0) / 3.0) / (2.0 * ((r + 1.0).powi(2) - v));
        Self {
            r: r as usize,
            a,
            over: 1.0 / (2.0 * r + 1.0 + 2.0 * a),
        }
    }

    /// Spreads `line` out three times, as if what is past either end were
    /// nothing; `sums` is room to work in.
    fn thrice(&self, line: &mut [f32], sums: &mut Vec<f32>) {
        for _ in 0..3 {
            self.once(line, sums);
        }
    }

    fn once(&self, line: &mut [f32], sums: &mut Vec<f32>) {
        // All that comes before each place, so that what is in any stretch
        // is one of these less another, however long the stretch is.
        sums.clear();
        sums.push(0.0);
        let mut total = 0.0;
        for v in line.iter() {
            total += v;
            sums.push(total);
        }
        let n = line.len() as isize;
        let between = |from: isize, to: isize| {
            sums[to.clamp(0, n) as usize] - sums[from.clamp(0, n) as usize]
        };
        let r = self.r as isize;
        for (i, v) in line.iter_mut().enumerate() {
            let i = i as isize;
            let inner = between(i - r, i + r + 1);
            let ends = between(i - r - 1, i - r) + between(i + r + 1, i + r + 2);
            *v = (inner + self.a * ends) * self.over;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_spreads_out_as_far_as_the_blur_says_and_no_less_is_left() {
        for sigma in [0.25, 0.6, 1.0, 2.5, 8.0, 20.0] {
            let mut line = vec![0.0; 401];
            line[200] = 1.0;
            Spread::of(sigma).thrice(&mut line, &mut Vec::new());
            let total: f32 = line.iter().sum();
            let spread: f32 = line
                .iter()
                .enumerate()
                .map(|(i, v)| (i as f32 - 200.0).powi(2) * v)
                .sum();
            assert!((total - 1.0).abs() < 1e-4, "{sigma}: {total}");
            assert!(
                (spread.sqrt() - sigma).abs() < 0.01 * sigma,
                "{sigma}: {}",
                spread.sqrt()
            );
            // Even, and highest in the middle.
            assert!((line[190] - line[210]).abs() < 1e-6);
            assert!(line[200] > line[201] && line[201] >= line[202]);
        }
    }

    #[test]
    fn a_glyph_blurred_is_bigger_by_the_room_its_blur_takes() {
        let image = GlyphImage {
            left: 1,
            top: 10,
            width: 4,
            height: 6,
            color: false,
            data: vec![255; 24],
        };
        let out = blurred(&image, 2.0);
        assert_eq!((out.width, out.height), (4 + 12, 6 + 12));
        assert_eq!((out.left, out.top), (1 - 6, 10 + 6));
        assert!(!out.color);
        let at = |x: usize, y: usize| out.data[y * 16 + x];
        // Darkest in the middle, fading out to nothing at the edges.
        assert!(at(8, 9) > at(8, 4) && at(8, 4) > at(8, 1));
        assert_eq!(at(0, 0), 0);
        // Most of what there was is still there.
        let total: u32 = out.data.iter().map(|&v| v as u32).sum();
        assert!(total.abs_diff(24 * 255) < 24 * 255 / 50, "{total}");
    }

    #[test]
    fn a_color_glyph_is_blurred_by_its_alpha() {
        // One opaque red pixel and one clear, premultiplied.
        let image = GlyphImage {
            left: 0,
            top: 1,
            width: 2,
            height: 1,
            color: true,
            data: vec![255, 0, 0, 255, 0, 0, 0, 0],
        };
        let out = blurred(&image, 1.0);
        assert!(!out.color);
        assert_eq!(out.data.len(), (out.width * out.height) as usize);
        let at = |x: usize| out.data[3 * out.width as usize + x];
        // Left of the middle is the opaque one.
        assert!(at(3) > at(4) && at(4) > at(5));
    }
}
