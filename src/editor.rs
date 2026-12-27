use crate::{Clip, FRAME};
use image::{GrayAlphaImage, GrayImage};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Editor {
    #[serde(skip)]
    pub source: Vec<GrayAlphaImage>,
    pub name: String,
    pub fit: usize,
    pub zoom: i32,
    pub offset: (f32, f32),
    pub rotation: usize,
    pub flip: [bool; 2],
    pub threshold: i32,
    pub mode: usize,
    pub invert: bool,
    pub white: bool,
    pub start: usize,
    pub end: usize,
    pub fps: i32,
    pub index: usize,
    pub playing: bool,
    #[serde(skip)]
    pub frames: Vec<[u8; FRAME]>,
}

impl Editor {
    pub fn new() -> Self {
        let mut editor = Self {
            source: vec![landscape().into_luma_alpha8()],
            name: "Лунная ночь".into(),
            fit: 1,
            zoom: 100,
            offset: (0., 0.),
            rotation: 0,
            flip: [false; 2],
            threshold: 128,
            mode: 0,
            invert: false,
            white: false,
            start: 0,
            end: 0,
            fps: 6,
            index: 0,
            playing: false,
            frames: vec![],
        };
        editor.refresh();
        editor
    }

    pub fn reset(&mut self) {
        self.fit = 1;
        self.offset = (0., 0.);
        self.zoom = 100;
        self.rotation = 0;
        self.flip = [false; 2];
    }

    pub fn refresh(&mut self) {
        let count = self.end - self.start + 1;
        self.index %= count;
        self.frames = (0..count).map(|i| self.render(i)).collect();
    }

    pub fn clip(&self) -> Clip {
        let mut data = vec![self.fps as u8];
        for frame in &self.frames {
            data.extend_from_slice(frame);
        }
        Clip::new(data).unwrap()
    }

    pub fn preview(&self) -> GrayImage {
        let frame = &self.frames[self.index];
        GrayImage::from_fn(128, 64, |x, y| {
            let i = (128 * y + x) as usize;
            image::Luma([if frame[i / 8] & (128 >> (i % 8)) != 0 {
                255
            } else {
                0
            }])
        })
    }

    fn render(&self, index: usize) -> [u8; FRAME] {
        let src = &self.source[self.start + index];
        let (w, h) = (src.width() as f32, src.height() as f32);
        let (rw, rh) = if self.rotation % 2 == 0 {
            (w, h)
        } else {
            (h, w)
        };
        let (sx, sy) = (128. / rw, 64. / rh);
        let ratio = if self.fit == 0 {
            sx.min(sy)
        } else {
            sx.max(sy)
        };
        let scale = self.zoom as f32 / 100.;
        let background = if self.white { 255. } else { 0. };
        let mut light = [0f32; 8192];
        // Map the centre of each OLED pixel back into the original image.
        for x in 0..128 {
            for y in 0..64 {
                let mut a = (x as f32 - 63.5 - self.offset.0) / scale;
                let mut b = (y as f32 - 31.5 - self.offset.1) / scale;
                if self.flip[0] {
                    a = -a;
                }
                if self.flip[1] {
                    b = -b;
                }
                if self.fit == 2 {
                    a /= sx;
                    b /= sy;
                } else {
                    a /= ratio;
                    b /= ratio;
                }
                let (u, v) = match self.rotation {
                    1 => (b, -a),
                    2 => (-a, -b),
                    3 => (-b, a),
                    _ => (a, b),
                };
                let (px, py) = (u + w / 2., v + h / 2.);
                light[y * 128 + x] = if px >= 0. && py >= 0. && px < w && py < h {
                    let [gray, alpha] = src.get_pixel(px as u32, py as u32).0;
                    background + (gray as f32 - background) * alpha as f32 / 255.
                } else {
                    background
                };
            }
        }
        let bayer = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
        let mut data = [0; FRAME];
        for i in 0..8192 {
            let x = i % 128;
            let bias = if self.mode == 1 {
                (bayer[i / 128 % 4 * 4 + x % 4] as f32 - 7.5) * 12.
            } else {
                0.
            };
            let on = light[i] >= self.threshold as f32 + bias;
            if on != self.invert {
                data[i / 8] |= 128 >> (i % 8);
            }
            if self.mode == 2 {
                let err = (light[i] - if on { 255. } else { 0. }) / 16.;
                if x < 127 {
                    light[i + 1] += err * 7.;
                }
                if i < 8064 {
                    if x > 0 {
                        light[i + 127] += err * 3.;
                    }
                    light[i + 128] += err * 5.;
                    if x < 127 {
                        light[i + 129] += err;
                    }
                }
            }
        }
        data
    }
}

fn landscape() -> image::DynamicImage {
    let mut img = GrayImage::new(128, 64);
    let mut seed = 41u64;
    let mut random = || {
        seed = seed * 16807 % 2147483647;
        seed as f32 / 2147483647.
    };
    let mut pixel = |x: i32, y: i32, on: bool| {
        if (0..128).contains(&x) && (0..64).contains(&y) {
            img.put_pixel(x as u32, y as u32, image::Luma([if on { 255 } else { 0 }]));
        }
    };
    for _ in 0..78 {
        pixel((random() * 128.) as i32, (random() * 36.) as i32, true);
    }
    for (x, y) in [(15, 12), (56, 8), (111, 20), (72, 23)] {
        for d in -1..=1 {
            pixel(x + d, y, true);
            pixel(x, y + d, true);
        }
    }
    for x in 0i32..128 {
        for y in 0i32..32 {
            if (x - 91).pow(2) + (y - 17).pow(2) < 100 && (x - 96).pow(2) + (y - 13).pow(2) > 81 {
                pixel(x, y, true);
            }
        }
    }
    for (cx, top, slope) in [
        (68, 24, 0.75),
        (103, 30, 0.63),
        (17, 28, 0.8),
        (42, 15, 0.94),
    ] {
        for x in 0i32..128 {
            let h = top + ((x - cx).abs() as f32 * slope + random() * 2.).round() as i32;
            for y in h..49 {
                let density = if x < cx { 0.85 } else { 0.22 };
                pixel(
                    x,
                    y,
                    y == h || random() < density * (1. - (y - h) as f32 / 14.),
                );
            }
        }
    }
    for x in (0i32..128).step_by(2) {
        let height = (3. + random() * 5. + 16. * ((x - 64).abs() as f32 / 64.).powi(5)) as i32;
        for j in 0..height {
            let width = j / 5;
            for k in -width - 1..=width + 1 {
                pixel(x + k, 49 - height + j, k.abs() <= width);
            }
        }
    }
    for _ in 0..90 {
        let x = (random() * 128.) as i32;
        let y = 49 + (random() * 15.) as i32;
        for j in 0..=(random() * 6.) as i32 {
            pixel(x + j, y, true);
        }
    }
    img.into()
}
