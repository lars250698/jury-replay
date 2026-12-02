//! Synthetic camera scenes for development without cameras.
//!
//! Each frame has a textured background (so JPEG sizes are realistic), a
//! barbell moving up and down (motion), per-frame sensor noise, and a
//! burned-in camera number, frame counter and clock (to check sync and
//! latency by eye).

use codec::YuvImage;

/// Fast deterministic PRNG (xorshift64*).
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    #[inline]
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Smooth value noise in [0, 1] from a random lattice.
struct ValueNoise {
    cell: usize,
    gw: usize,
    grid: Vec<f32>,
}

impl ValueNoise {
    fn new(w: usize, h: usize, cell: usize, rng: &mut Rng) -> Self {
        let gw = w / cell + 2;
        let gh = h / cell + 2;
        ValueNoise { cell, gw, grid: (0..gw * gh).map(|_| rng.unit()).collect() }
    }
    fn at(&self, x: usize, y: usize) -> f32 {
        let (cx, cy) = (x / self.cell, y / self.cell);
        let fx = (x % self.cell) as f32 / self.cell as f32;
        let fy = (y % self.cell) as f32 / self.cell as f32;
        let s = |t: f32| t * t * (3.0 - 2.0 * t);
        let (fx, fy) = (s(fx), s(fy));
        let g = |gx: usize, gy: usize| self.grid[gy * self.gw + gx];
        let a = g(cx, cy) + (g(cx + 1, cy) - g(cx, cy)) * fx;
        let b = g(cx, cy + 1) + (g(cx + 1, cy + 1) - g(cx, cy + 1)) * fx;
        a + (b - a) * fy
    }
}

/// A YUV colour (BT.709 video range).
#[derive(Clone, Copy)]
pub struct Yuv(pub u8, pub u8, pub u8);

pub const WHITE: Yuv = Yuv(235, 128, 128);
pub const BLACK: Yuv = Yuv(16, 128, 128);
const STEEL: Yuv = Yuv(170, 126, 130);
const RACK: Yuv = Yuv(50, 132, 126);
const PLATE_RED: Yuv = Yuv(63, 102, 240);
const PLATE_BLUE: Yuv = Yuv(32, 240, 118);
const LIFTER: Yuv = Yuv(70, 120, 150);

/// Generates frames for one synthetic camera.
pub struct Scene {
    width: usize,
    height: usize,
    camera: u8,
    base: YuvImage,
    work: YuvImage,
    rng: Rng,
    /// Standard deviation of per-frame luma noise (0 disables it).
    pub noise: f32,
    noise_lut: Vec<i8>,
}

impl Scene {
    /// `camera` is 1-based and only affects the look and the burned-in label.
    pub fn new(width: usize, height: usize, camera: u8) -> Self {
        assert!(width.is_multiple_of(2) && width >= 64 && height >= 64);
        let mut rng = Rng::new(0xC0FFEE + camera as u64);
        let cw = width / 2;
        let mut base = YuvImage {
            width,
            height,
            chroma_width: cw,
            chroma_height: height,
            y: vec![0; width * height],
            u: vec![0; cw * height],
            v: vec![0; cw * height],
        };
        let octaves = [
            ValueNoise::new(width, height, (width / 12).max(8), &mut rng),
            ValueNoise::new(width, height, 24, &mut rng),
            ValueNoise::new(width, height, 6, &mut rng),
            ValueNoise::new(width, height, 2, &mut rng),
        ];
        let amps = [90.0, 35.0, 14.0, 6.0];
        let tint = ValueNoise::new(width, height, (width / 6).max(8), &mut rng);
        let hue = camera as f32 * 1.7;
        for y in 0..height {
            // Floor: darker lower third, like a platform.
            let floor = if y > height * 2 / 3 { -30.0 } else { 0.0 };
            for x in 0..width {
                let mut l = 40.0 + floor;
                for (o, a) in octaves.iter().zip(amps) {
                    l += o.at(x, y) * a;
                }
                base.y[y * width + x] = l.clamp(16.0, 235.0) as u8;
            }
            for x in 0..cw {
                let t = tint.at(x * 2, y) - 0.5;
                base.u[y * cw + x] = (128.0 + 30.0 * t * hue.cos()) as u8;
                base.v[y * cw + x] = (128.0 + 30.0 * t * hue.sin()) as u8;
            }
        }
        // Rack posts.
        fill_rect(&mut base, width / 5, height / 6, width / 40, height * 2 / 3, RACK);
        fill_rect(&mut base, width * 4 / 5 - width / 40, height / 6, width / 40, height * 2 / 3, RACK);

        // Gaussian-ish noise lookup (sum of uniforms), indexed by random bytes.
        let noise_lut = (0..4096)
            .map(|_| {
                let s: f32 = (0..4).map(|_| rng.unit() - 0.5).sum::<f32>() * 1.7320508;
                (s * 127.0 / 3.0).clamp(-127.0, 127.0) as i8
            })
            .collect();

        Scene { width, height, camera, base, work: YuvImage::default(), rng, noise: 2.0, noise_lut }
    }

    pub fn width(&self) -> usize {
        self.width
    }
    pub fn height(&self) -> usize {
        self.height
    }

    /// Render frame `n` as planar 4:2:2. `clock_ms` is the burned-in wall clock
    /// (milliseconds since midnight).
    pub fn render_planes(&mut self, n: u64, clock_ms: u64, fps: f64) -> &YuvImage {
        let (w, h) = (self.width, self.height);
        self.work.clone_from(&self.base);
        let img = &mut self.work;

        // Barbell: 4 s squat cycle.
        let t = n as f64 / fps;
        let phase = (t * std::f64::consts::TAU / 4.0).sin() as f32;
        let bar_y = (h as f32 * (0.38 + 0.14 * phase)) as usize;
        let bar_h = (h / 90).max(2);
        // Lifter body under the bar.
        fill_rect(img, w * 9 / 20, bar_y, w / 10, h * 2 / 3 - bar_y + h / 8, LIFTER);
        fill_rect(img, w * 3 / 20, bar_y, w * 7 / 10, bar_h, STEEL);
        let plate_w = w / 45;
        let plate_h = h / 4;
        for (i, c) in [PLATE_RED, PLATE_BLUE, PLATE_RED].iter().enumerate() {
            let off = i * (plate_w + 2);
            let py = bar_y.saturating_sub(plate_h / 2 - bar_h / 2);
            fill_rect(img, w * 7 / 40 + off, py, plate_w, plate_h, *c);
            fill_rect(img, w * 33 / 40 - off - plate_w, py, plate_w, plate_h, *c);
        }

        // Sensor noise on luma.
        if self.noise > 0.0 {
            let k = self.noise / (127.0 / 3.0);
            let scaled: Vec<i16> = self.noise_lut.iter().map(|v| (*v as f32 * k).round() as i16).collect();
            for chunk in img.y.chunks_mut(5) {
                let mut r = self.rng.next_u64();
                for p in chunk {
                    let d = scaled[(r & 4095) as usize];
                    r >>= 12;
                    *p = (*p as i16 + d).clamp(16, 235) as u8;
                }
            }
        }

        // Burned-in overlay: "CAM n  frame  HH:MM:SS.mmm".
        let digit_h = (h / 14).max(14);
        let ms = clock_ms % 86_400_000;
        let label = format!(
            "C{} {:06} {:02}:{:02}:{:02}.{:03}",
            self.camera,
            n % 1_000_000,
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        );
        draw_text(img, w / 40, h - digit_h * 2, digit_h, &label);
        &self.work
    }

    /// Render frame `n` as packed UYVY into `out`.
    pub fn render_uyvy(&mut self, n: u64, clock_ms: u64, fps: f64, out: &mut Vec<u8>) {
        self.render_planes(n, clock_ms, fps);
        self.work.to_uyvy(out);
    }
}

/// Fill a rectangle in a 4:2:2 or 4:2:0 image (clipped to the image).
pub fn fill_rect(img: &mut YuvImage, x: usize, y: usize, w: usize, h: usize, c: Yuv) {
    let x1 = (x + w).min(img.width);
    let y1 = (y + h).min(img.height);
    if x >= x1 || y >= y1 {
        return;
    }
    for row in y..y1 {
        img.y[row * img.width + x..row * img.width + x1].fill(c.0);
    }
    let vs = img.height / img.chroma_height.max(1);
    let (cx0, cx1) = (x / 2, x1.div_ceil(2).min(img.chroma_width));
    for crow in y / vs..y1.div_ceil(vs).min(img.chroma_height) {
        let o = crow * img.chroma_width;
        img.u[o + cx0..o + cx1].fill(c.1);
        img.v[o + cx0..o + cx1].fill(c.2);
    }
}

// Seven-segment glyphs: bits a b c d e f g.
const SEG: [u8; 10] = [0x7E, 0x30, 0x6D, 0x79, 0x33, 0x5B, 0x5F, 0x70, 0x7F, 0x7B];

/// Draw digits, ':', '.', ' ' and 'C' as seven-segment text on a black box.
pub fn draw_text(img: &mut YuvImage, x: usize, y: usize, dh: usize, text: &str) {
    let dw = dh / 2;
    let t = (dh / 8).max(2);
    let adv = dw + t * 2;
    let total = text.chars().map(|c| if c == ':' || c == '.' { t * 3 } else { adv }).sum::<usize>();
    fill_rect(img, x.saturating_sub(t * 2), y.saturating_sub(t * 2), total + t * 4, dh + t * 4, BLACK);
    let mut cx = x;
    for ch in text.chars() {
        let segs = match ch {
            '0'..='9' => SEG[ch as usize - '0' as usize],
            'C' => 0x4E,
            ':' => {
                fill_rect(img, cx, y + dh / 4, t, t, WHITE);
                fill_rect(img, cx, y + dh * 3 / 4 - t, t, t, WHITE);
                cx += t * 3;
                continue;
            }
            '.' => {
                fill_rect(img, cx, y + dh - t, t, t, WHITE);
                cx += t * 3;
                continue;
            }
            _ => 0,
        };
        let half = dh / 2;
        let rects = [
            (0x40, cx, y, dw, t),                        // a
            (0x20, cx + dw - t, y, t, half),             // b
            (0x10, cx + dw - t, y + half, t, dh - half), // c
            (0x08, cx, y + dh - t, dw, t),               // d
            (0x04, cx, y + half, t, dh - half),          // e
            (0x02, cx, y, t, half),                      // f
            (0x01, cx, y + half - t / 2, dw, t),         // g
        ];
        for (bit, rx, ry, rw, rh) in rects {
            if segs & bit != 0 {
                fill_rect(img, rx, ry, rw, rh, WHITE);
            }
        }
        cx += adv;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_differ_and_have_expected_size() {
        let mut s = Scene::new(320, 180, 1);
        let mut a = Vec::new();
        let mut b = Vec::new();
        s.render_uyvy(0, 0, 50.0, &mut a);
        s.render_uyvy(25, 500, 50.0, &mut b);
        assert_eq!(a.len(), 320 * 2 * 180);
        assert_ne!(a, b);
    }
}
