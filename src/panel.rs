use crate::desktop::App;
use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

pub const WIDTH: i32 = 1060;
pub const HEIGHT: i32 = 726;
pub const DISPLAY: Area = Area(44, 149, 640, 320);

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Open,
    Send,
    Save,
    Move,
    Play,
    Reset,
    Center,
    Rotate,
    Flip(usize),
    Fit(usize),
    Dither(usize),
    Invert,
    White,
    Start,
    End,
    Zoom,
    Threshold,
    Speed,
    Frame,
}

#[derive(Clone, Copy)]
pub struct Area(pub i32, pub i32, pub i32, pub i32);
impl Area {
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.0 && y >= self.1 && x < self.0 + self.2 && y < self.1 + self.3
    }
    pub fn fraction(self, x: i32) -> f32 {
        ((x - self.0) as f32 / self.2 as f32).clamp(0., 1.)
    }
}

const BG: u32 = 0x0b0b0e;
const CARD: u32 = 0x18181b;
const BUTTON: u32 = 0x29292e;
const TEXT: u32 = 0xf5f5f8;
const DIM: u32 = 0xa2a2ad;
const BLUE: u32 = 0xaddaff;

fn color(rgb: u32) -> u32 {
    rgb.swap_bytes() >> 8
}

struct Panel<'a> {
    dc: HDC,
    hits: Vec<(Area, Action)>,
    fades: &'a [(Action, f32)],
    press: Option<(Action, std::time::Instant)>,
}

impl Panel<'_> {
    unsafe fn rect(&self, Area(x, y, w, h): Area, r: i32, c: u32) {
        let brush = CreateSolidBrush(color(c));
        let old = SelectObject(self.dc, brush);
        RoundRect(self.dc, x, y, x + w + 1, y + h + 1, r * 2, r * 2);
        SelectObject(self.dc, old);
        DeleteObject(brush);
    }

    unsafe fn label(&self, Area(x, y, w, h): Area, s: &str, size: i32, c: u32, center: bool) {
        if s.is_empty() {
            return;
        }
        let font = CreateFontW(
            -size,
            0,
            0,
            0,
            if size >= 17 { 600 } else { 400 },
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            windows_sys::w!("Segoe UI"),
        );
        let old = SelectObject(self.dc, font);
        SetTextColor(self.dc, color(c));
        let string: Vec<u16> = s.encode_utf16().collect();
        let mut bounds = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        DrawTextW(
            self.dc,
            string.as_ptr(),
            string.len() as i32,
            &mut bounds,
            flags | if center { DT_CENTER } else { DT_LEFT },
        );
        SelectObject(self.dc, old);
        DeleteObject(font);
    }

    unsafe fn button(&mut self, area: Area, s: &str, action: Action, active: bool) {
        let (bg, fg) = if action == Action::Send {
            (BLUE, BG)
        } else if active {
            (0x29435a, BLUE)
        } else {
            (BUTTON, TEXT)
        };
        let glow = self
            .fades
            .iter()
            .find(|(id, _)| *id == action)
            .map_or(0., |(_, t)| *t);
        let press = self
            .press
            .filter(|(id, _)| *id == action)
            .map_or(0., |(_, start)| {
                let t = (start.elapsed().as_secs_f32() / 0.19).min(1.);
                (1. - t).powi(2)
            });
        let inset = (press * 3.).round() as i32;
        let Area(x, y, w, h) = area;
        let face = Area(x + inset, y + inset, w - 2 * inset, h - 2 * inset);
        let shade = (glow * 18. + press * 20.) as u32;
        self.rect(
            face,
            10,
            if action == Action::Send {
                bg - (press * 30.) as u32 * 0x010100
            } else {
                bg + shade * 0x010101
            },
        );
        self.label(face, s, 15, fg, true);
        self.hits.push((area, action));
    }

    unsafe fn group(
        &mut self,
        Area(x, y, w, h): Area,
        labels: &[&str],
        selected: usize,
        action: fn(usize) -> Action,
    ) {
        let stride = (w + 6) / labels.len() as i32;
        for (i, s) in labels.iter().enumerate() {
            self.button(
                Area(x + stride * i as i32, y, stride - 6, h),
                s,
                action(i),
                selected == i,
            );
        }
    }

    unsafe fn slider(&mut self, area: Area, ratio: f32, action: Action) {
        let Area(x, y, w, h) = area;
        let mid = y + h / 2;
        let pos = (ratio * w as f32).round() as i32;
        self.rect(Area(x, mid - 2, w, 5), 2, 0x3b3b40);
        if pos > 0 {
            self.rect(Area(x, mid - 2, pos, 5), 2, BLUE);
        }
        self.rect(Area(x + pos - 7, mid - 7, 14, 14), 7, TEXT);
        self.hits.push((Area(x - 6, y, w + 12, h), action));
    }

    unsafe fn toggle(&mut self, y: i32, s: &str, on: bool, action: Action) {
        let area = Area(750, y, 264, 32);
        self.label(area, s, 15, TEXT, false);
        self.rect(
            Area(976, y + 5, 38, 22),
            11,
            if on { BLUE } else { 0x404044 },
        );
        self.rect(
            Area(if on { 995 } else { 979 }, y + 8, 16, 16),
            8,
            if on { BG } else { TEXT },
        );
        self.hits.push((area, action));
    }

    unsafe fn draw(&mut self, app: &App) {
        use Action::*;
        let e = &app.editor;
        self.rect(Area(0, 0, WIDTH, HEIGHT), 0, BG);
        windows_sys::Win32::UI::WindowsAndMessaging::DrawIconEx(
            self.dc,
            20,
            20,
            app.icon,
            40,
            40,
            0,
            std::ptr::null_mut(),
            windows_sys::Win32::UI::WindowsAndMessaging::DI_NORMAL,
        );
        self.label(Area(68, 16, 290, 48), "OLED Studio", 26, TEXT, false);
        self.button(Area(690, 20, 155, 40), "Открыть файл", Open, false);
        self.button(Area(858, 20, 180, 40), "На дисплей   →", Send, false);
        for area in [
            Area(20, 80, 688, 456),
            Area(20, 552, 688, 116),
            Area(724, 80, 314, 280),
            Area(724, 376, 314, 292),
        ] {
            self.rect(area, 22, CARD);
        }
        self.label(Area(44, 96, 260, 25), "Предпросмотр", 18, TEXT, false);
        self.label(Area(44, 120, 420, 21), &e.name, 14, DIM, false);
        self.label(
            Area(520, 99, 164, 32),
            "SSD1306    ·    128 × 64",
            14,
            DIM,
            true,
        );
        self.rect(DISPLAY, 8, 0x101013);
        let frame = &e.frames[e.index];
        // Two stock DC brush colours avoid allocating a brush for every pixel.
        let old = SelectObject(self.dc, GetStockObject(DC_BRUSH));
        for lit in [false, true] {
            SetDCBrushColor(self.dc, color(if lit { 0xc3e3ff } else { 0x252529 }));
            for i in 0..8192 {
                if (frame[i / 8] & (128 >> (i % 8)) != 0) == lit {
                    let x = DISPLAY.0 + (i % 128) as i32 * 5;
                    let y = DISPLAY.1 + (i / 128) as i32 * 5;
                    Ellipse(self.dc, x, y, x + 5, y + 5);
                }
            }
        }
        SelectObject(self.dc, old);
        self.hits.push((DISPLAY, Move));
        self.button(
            Area(44, 484, 42, 34),
            if e.playing { "Ⅱ" } else { "▶" },
            Play,
            false,
        );
        self.slider(
            Area(106, 484, 415, 34),
            e.index as f32 / (e.frames.len() - 1).max(1) as f32,
            Frame,
        );
        self.label(
            Area(536, 484, 66, 34),
            &format!("{} / {}", e.index + 1, e.frames.len()),
            14,
            DIM,
            true,
        );
        self.button(Area(612, 484, 72, 34), "↓ PNG", Save, false);
        self.label(Area(44, 564, 160, 32), "Анимация", 18, TEXT, false);
        self.label(
            Area(364, 564, 94, 32),
            &format!("{} кадр/с", e.fps),
            14,
            BLUE,
            false,
        );
        self.slider(Area(459, 564, 225, 32), (e.fps - 1) as f32 / 23., Speed);
        if e.source.len() > 1 {
            let last = (e.source.len() - 1) as f32;
            self.label(
                Area(44, 606, 130, 38),
                &format!("Начало   {}", e.start + 1),
                14,
                TEXT,
                false,
            );
            self.slider(Area(154, 606, 184, 38), e.start as f32 / last, Start);
            self.label(
                Area(366, 606, 120, 38),
                &format!("Конец   {}", e.end + 1),
                14,
                TEXT,
                false,
            );
            self.slider(Area(480, 606, 204, 38), e.end as f32 / last, End);
        } else {
            self.label(
                Area(44, 606, 640, 38),
                "Откройте GIF или видео для выбора фрагмента",
                15,
                DIM,
                false,
            );
        }

        self.label(Area(750, 98, 170, 32), "Кадрирование", 18, TEXT, false);
        self.button(Area(924, 98, 90, 32), "Сбросить", Reset, false);
        self.group(
            Area(750, 146, 264, 34),
            &["Вписать", "Заполнить", "Растянуть"],
            e.fit,
            Fit,
        );
        self.label(
            Area(750, 194, 260, 24),
            &format!("Масштаб     {}%", e.zoom),
            15,
            TEXT,
            false,
        );
        self.slider(Area(750, 220, 264, 30), (e.zoom - 25) as f32 / 475., Zoom);
        self.label(
            Area(750, 250, 272, 25),
            "Двигайте фото мышью на экране",
            14,
            DIM,
            false,
        );
        self.button(Area(750, 296, 78, 38), "↻  90°", Rotate, false);
        self.button(Area(836, 296, 52, 38), "↔", Flip(0), e.flip[0]);
        self.button(Area(896, 296, 52, 38), "↕", Flip(1), e.flip[1]);
        self.button(Area(956, 296, 58, 38), "◎", Center, false);

        self.label(Area(750, 394, 260, 30), "Изображение", 18, TEXT, false);
        self.label(
            Area(750, 438, 260, 24),
            &format!("Порог яркости     {}", e.threshold),
            15,
            TEXT,
            false,
        );
        self.slider(
            Area(750, 466, 264, 28),
            e.threshold as f32 / 255.,
            Threshold,
        );
        self.label(Area(750, 506, 270, 24), "Дизеринг", 15, TEXT, false);
        self.group(
            Area(750, 539, 264, 34),
            &["Нет", "Байер", "Флойд"],
            e.mode,
            Dither,
        );
        self.toggle(585, "Инверсия", e.invert, Invert);
        self.toggle(621, "Белый фон", e.white, White);
        self.label(
            Area(28, 679, 260, 32),
            &format!(
                "{}   ·   TCP {}",
                if app.online {
                    "ESP8266 в сети"
                } else {
                    "Нет связи"
                },
                app.port
            ),
            14,
            DIM,
            false,
        );
        self.label(Area(313, 679, 720, 32), &app.status, 14, BLUE, false);
    }
}

pub unsafe fn paint(hwnd: windows_sys::Win32::Foundation::HWND, app: &mut App) {
    let mut ps = std::mem::zeroed();
    let target = BeginPaint(hwnd, &mut ps);
    let dc = CreateCompatibleDC(target);
    let bitmap = CreateCompatibleBitmap(target, WIDTH, HEIGHT);
    let previous = SelectObject(dc, bitmap);
    SelectObject(dc, GetStockObject(NULL_PEN));
    SetBkMode(dc, TRANSPARENT as i32);
    let mut panel = Panel {
        dc,
        hits: vec![],
        fades: &app.fades,
        press: app.press,
    };
    panel.draw(app);
    app.hits = panel.hits;
    let mut bounds = std::mem::zeroed();
    GetClientRect(hwnd, &mut bounds);
    SetStretchBltMode(target, HALFTONE);
    StretchBlt(
        target,
        0,
        0,
        bounds.right,
        bounds.bottom,
        dc,
        0,
        0,
        WIDTH,
        HEIGHT,
        SRCCOPY,
    );
    SelectObject(dc, previous);
    DeleteObject(bitmap);
    DeleteDC(dc);
    EndPaint(hwnd, &ps);
}
