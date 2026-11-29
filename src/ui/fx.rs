//! Effects: the animation spring, and the frosted, refracting glass of the wheel and toasts.

use std::f32::consts::TAU;

use super::gfx::{Painter, Shape, WHITE};
use crate::sys::ocr::Image;

/// Damped spring moving `value` toward a target.
#[derive(Clone, Copy, Default)]
pub struct Spring {
    pub value: f32,
    speed: f32,
}

impl Spring {
    pub fn at(value: f32) -> Spring {
        Spring { value, speed: 0.0 }
    }

    /// Advances by `dt` seconds. Once the movement is too small to see (`tolerance`), snaps
    /// to the target and returns true.
    pub fn step(&mut self, target: f32, response: f32, damping: f32, dt: f32, tolerance: f32) -> bool {
        let omega = TAU / response;
        // Small sub-steps keep the integration stable when a frame arrives late.
        let steps = (dt / 0.004).ceil().max(1.0);
        let h = dt / steps;
        for _ in 0..steps as usize {
            self.speed += (omega * omega * (target - self.value) - 2.0 * damping * omega * self.speed) * h;
            self.value += self.speed * h;
        }
        let done = (self.value - target).abs() < tolerance && self.speed.abs() < tolerance * 10.0;
        if done {
            *self = Spring::at(target);
        }
        done
    }
}

/// A translucent pane: a sheen falling from the top, and light catching the rim.
pub fn pane(p: &Painter, shape: &Shape, brightness: f32) {
    let white = |a: f32| WHITE.alpha(a * brightness);
    p.fill_gradient(shape, (0.0, 0.0), (0.0, 1.0), &[(0.0, white(0.13)), (0.5, white(0.065)), (1.0, white(0.05))]);
    let rim = brightness.min(1.4) / brightness;
    let stops =
        [(0.0, white(0.62 * rim)), (0.32, white(0.14 * rim)), (0.68, white(0.07 * rim)), (1.0, white(0.34 * rim))];
    p.stroke_gradient(shape, (0.15, 0.0), (0.85, 1.0), &stops, 1.1);
}

fn box_blur(pixels: &mut [u8], w: usize, h: usize, radius: usize) {
    let mut line = Vec::new();
    let r = radius as isize;
    // One horizontal pass, then one vertical, each with a running sum.
    for (count, length, step, stride) in [(h, w, 4, w * 4), (w, h, w * 4, 4)] {
        for i in 0..count {
            let at = |j: usize| i * stride + j * step;
            line.clear();
            line.extend((0..length).map(|j| [pixels[at(j)], pixels[at(j) + 1], pixels[at(j) + 2]]));
            let sample = |j: isize| line[j.clamp(0, length as isize - 1) as usize];
            let mut sum: [u32; 3] = std::array::from_fn(|c| (-r..=r).map(|j| sample(j)[c] as u32).sum());
            for j in 0..length {
                let (add, drop) = (sample(j as isize + r + 1), sample(j as isize - r));
                for (c, s) in sum.iter_mut().enumerate() {
                    pixels[at(j) + c] = (*s / (2 * radius as u32 + 1)) as u8;
                    *s = *s + add[c] as u32 - drop[c] as u32;
                }
            }
        }
    }
}

/// Shrinks the image by `factor`, blurs it and boosts the colours: the frosted backdrop
/// seen through the glass once stretched back up.
pub fn frost(src: &Image, factor: usize, radius: usize) -> Image {
    let (w, h) = ((src.width / factor).max(1), (src.height / factor).max(1));
    let mut small = vec![255u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut n) = ([0u32; 3], 0);
            for sy in y * factor..((y + 1) * factor).min(src.height) {
                for sx in x * factor..((x + 1) * factor).min(src.width) {
                    let at = (sy * src.width + sx) * 4;
                    for (total, &v) in sum.iter_mut().zip(&src.pixels[at..at + 3]) {
                        *total += v as u32;
                    }
                    n += 1;
                }
            }
            for (c, s) in sum.iter().enumerate() {
                small[(y * w + x) * 4 + c] = (s / n.max(1)) as u8;
            }
        }
    }
    // Three box passes approximate a Gaussian.
    for _ in 0..3 {
        box_blur(&mut small, w, h, radius);
    }
    for p in small.chunks_exact_mut(4) {
        // Vibrancy: push each channel away from the pixel's luminance.
        let luma = 0.07 * p[0] as f32 + 0.72 * p[1] as f32 + 0.21 * p[2] as f32;
        for c in &mut p[..3] {
            *c = (luma + (*c as f32 - luma) * 1.5).clamp(0.0, 255.0) as u8;
        }
    }
    Image { width: w, height: h, pixels: small }
}

/// Refraction: near each circular edge the backdrop is bent, as through a thick glass rim.
/// `size` is the logical width of the square the image covers; the rims are radii within it.
pub fn lens(frosted: &Image, size: f32, rims: &[(f32, f32)]) -> Image {
    const BEND: f32 = 24.0;
    const DEPTH: f32 = 18.0;
    let n = (size as usize).max(1);
    let centre = size / 2.0;
    let (kx, ky) = (frosted.width as f32 / size, frosted.height as f32 / size);
    let pixels = (0..n * n)
        .flat_map(|i| {
            let (dx, dy) = ((i % n) as f32 + 0.5 - centre, (i / n) as f32 + 0.5 - centre);
            let r = dx.hypot(dy).max(0.001);
            let near = |edge: f32| (1.0 - edge / DEPTH).max(0.0).powi(2);
            let shift = rims
                .iter()
                .rfind(|(inner, outer)| (*inner..=*outer).contains(&r))
                .map_or(0.0, |&(inner, outer)| BEND * (near(r - inner) - near(outer - r)));
            let k = (r + shift) / r;
            let c = frosted.sample((centre + dx * k) * kx - 0.5, (centre + dy * k) * ky - 0.5);
            [c[0] as u8, c[1] as u8, c[2] as u8, 255]
        })
        .collect();
    Image { width: n, height: n, pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frost_and_lens_keep_a_flat_colour_flat() {
        let flat = Image { width: 64, height: 64, pixels: [90, 90, 90, 255].repeat(64 * 64) };
        let f = frost(&flat, 4, 2);
        assert_eq!((f.width, f.height), (16, 16));
        assert!(f.pixels.chunks_exact(4).all(|p| p[0].abs_diff(90) <= 1 && p[3] == 255));
        let l = lens(&f, 40.0, &[(5.0, 18.0)]);
        assert!(l.pixels.chunks_exact(4).all(|p| p[1].abs_diff(90) <= 1));
    }

    #[test]
    fn spring_settles_on_its_target() {
        let mut s = Spring::default();
        assert!((0..400).any(|_| s.step(1.0, 0.3, 0.8, 0.016, 0.001)));
        assert_eq!(s.value, 1.0);
    }
}
