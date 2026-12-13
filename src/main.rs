#![windows_subsystem = "windows"]

use std::{cell::RefCell, mem, ptr, time::{Duration, Instant}};
use windows_sys::Win32::{
    Foundation::*, Graphics::Dwm::DwmFlush, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
    UI::Input::KeyboardAndMouse::*, UI::WindowsAndMessaging::*,
};

// Крутилки
const COUNT: usize = 450;
const WIND: f32 = 12.0;

fn put(buf: &mut [u32], w: i32, h: i32, x: i32, y: i32, a: f32) {
    if x >= 0 && y >= 0 && x < w && y < h {
        let p = &mut buf[(y * w + x) as usize];
        let a = a as u32;
        if a > *p >> 24 {
            *p = a * 0x0101_0101; // белый с premultiplied alpha
        }
    }
}

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16_777_216.0
    }
}

#[derive(Clone, Copy)]
struct Flake { x: f32, y: f32, depth: f32, phase: f32, freq: f32 }

// расстояние от точки до отрезка
fn seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let k = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (px - ax - dx * k).hypot(py - ay - dy * k)
}

const SIZES: [f32; 4] = [3.0, 3.6, 4.3, 5.2];
const KINDS: usize = 3;
const TURNS: usize = 32; // кадров на 60 градусов

struct Sprite { side: i32, a: Vec<u8> }

fn sprite(r: f32, kind: usize, turn: usize) -> Sprite {
    // веточки: (где растёт на луче, длина), в долях радиуса
    let twigs: &[(f32, f32)] = match kind {
        0 => &[(0.55, 0.35)],
        1 => &[(0.4, 0.3), (0.7, 0.22)],
        _ => &[(0.72, 0.28)],
    };
    let sector = std::f32::consts::FRAC_PI_3;
    let rot = sector * turn as f32 / TURNS as f32;
    let side = (r * 2.0).ceil() as i32 + 3;
    let c = side as f32 / 2.0;
    let mut a = Vec::with_capacity((side * side) as usize);
    for y in 0..side {
        for x in 0..side {
            let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
            // все шесть лучей одинаковые, поэтому считаем один
            let ang = ((dy.atan2(dx) - rot + sector / 2.0).rem_euclid(sector) - sector / 2.0).abs();
            let (u, v) = (dx.hypot(dy) * ang.cos() / r, dx.hypot(dy) * ang.sin() / r);
            let mut d = seg(u, v, 0.0, 0.0, 1.0, 0.0);
            for &(at, len) in twigs {
                d = d.min(seg(u, v, at, 0.0, at + len * 0.6, len * 0.8));
            }
            a.push(((1.0 - d * r).clamp(0.0, 1.0) * 255.0) as u8);
        }
    }
    Sprite { side, a }
}

struct Snow {
    sprites: Vec<Sprite>,
    flakes: Vec<Flake>,
    pixels: *mut u32,
    dc: HDC,
    w: i32,
    h: i32,
    start: Instant,
    last: Instant,
}

impl Snow {
    fn frame(&mut self, hwnd: HWND) {
        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        let t = self.start.elapsed().as_secs_f32();
        // порывы: две волны с разными периодами
        let wind = WIND * ((t * 0.13).sin() + 0.5 * (t * 0.37).sin());
        let (w, h) = (self.w, self.h);
        let buf = unsafe { std::slice::from_raw_parts_mut(self.pixels, (w * h) as usize) };
        buf.fill(0);

        for f in &mut self.flakes {
            // дальние снежинки медленнее, мельче и бледнее
            let sway = (t * f.freq + f.phase).sin() * 14.0 * f.depth;
            f.x = (f.x + (wind * f.depth + sway) * dt).rem_euclid(w as f32);
            f.y += (18.0 + 70.0 * f.depth) * dt;
            if f.y > h as f32 + 5.0 {
                f.y = -5.0;
            }
            let alpha = 90.0 + 160.0 * f.depth;
            if f.depth < 0.45 {
                // дальние: мягкие точки
                let r = 0.8 + 2.4 * f.depth * f.depth;
                for py in (f.y - r - 1.0) as i32..=(f.y + r + 1.0) as i32 {
                    for px in (f.x - r - 1.0) as i32..=(f.x + r + 1.0) as i32 {
                        let d = (px as f32 + 0.5 - f.x).hypot(py as f32 + 0.5 - f.y);
                        put(buf, w, h, px, py, (r + 0.5 - d).clamp(0.0, 1.0) * alpha);
                    }
                }
                continue;
            }
            // ближние: настоящие снежинки, чем ближе, тем крупнее
            let size = (((f.depth - 0.45) / 0.55 * 4.0) as usize).min(3);
            let kind = (f.phase * 10.0) as usize % KINDS;
            let spin = (f.freq - 1.0) * 0.6; // в обе стороны и с разной скоростью
            let turn = ((t * spin + f.phase).rem_euclid(1.0) * TURNS as f32) as usize % TURNS;
            let s = &self.sprites[(size * KINDS + kind) * TURNS + turn];
            let (left, top) = (f.x - s.side as f32 / 2.0, f.y - s.side as f32 / 2.0);
            let (x0, y0) = (left.floor(), top.floor());
            let (fx, fy) = (left - x0, top - y0);
            let at = |x: i32, y: i32| {
                if x < 0 || y < 0 || x >= s.side || y >= s.side { 0.0 } else { s.a[(y * s.side + x) as usize] as f32 }
            };
            // билинейная выборка, чтобы двигались плавно, а не по пикселям
            for y in 0..=s.side {
                for x in 0..=s.side {
                    let up = at(x - 1, y - 1) * fx + at(x, y - 1) * (1.0 - fx);
                    let down = at(x - 1, y) * fx + at(x, y) * (1.0 - fx);
                    let v = up * fy + down * (1.0 - fy);
                    put(buf, w, h, x0 as i32 + x, y0 as i32 + y, v * alpha / 255.0);
                }
            }
        }

        unsafe {
            let size = SIZE { cx: w, cy: h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(hwnd, ptr::null_mut(), ptr::null(), &size, self.dc, &src, 0, &blend, ULW_ALPHA);
        }
    }
}

thread_local!(static SNOW: RefCell<Option<Snow>> = RefCell::new(None));

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY | WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

fn main() {
    unsafe {
        SetProcessDPIAware();
        let instance = GetModuleHandleW(ptr::null());
        let class: Vec<u16> = "snow\0".encode_utf16().collect();
        let mut wc: WNDCLASSW = mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);

        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        // прозрачное, пропускает клики, поверх всех, нет в панели задач
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, w, h,
            ptr::null_mut(), ptr::null_mut(), instance, ptr::null());

        let mut info: BITMAPINFO = mem::zeroed();
        info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(ptr::null_mut());
        let mut bits = ptr::null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if hwnd.is_null() || bmp.is_null() {
            return;
        }
        SelectObject(dc, bmp);

        let mut rng = Rng(0x9E37_79B9);
        let flakes = (0..COUNT)
            .map(|_| Flake {
                x: rng.next() * w as f32,
                y: rng.next() * h as f32,
                depth: 0.15 + 0.85 * rng.next().powi(2),
                phase: rng.next() * 6.28,
                freq: 0.5 + rng.next(),
            })
            .collect();
        let mut sprites = Vec::new();
        for r in SIZES {
            for kind in 0..KINDS {
                for turn in 0..TURNS {
                    sprites.push(sprite(r, kind, turn));
                }
            }
        }
        let now = Instant::now();
        SNOW.with(|s| {
            *s.borrow_mut() = Some(Snow { sprites, flakes, pixels: bits.cast(), dc, w, h, start: now, last: now })
        });

        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_ALT, b'S' as u32);

        let mut msg: MSG = mem::zeroed();
        loop {
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return;
                }
                DispatchMessageW(&msg);
            }
            // ждём кадр монитора; если DWM не ответил, просто спим
            if DwmFlush() < 0 {
                std::thread::sleep(Duration::from_millis(15));
            }
            SNOW.with(|s| {
                if let Some(s) = s.borrow_mut().as_mut() {
                    // на 120+ Гц рисуем не каждый кадр, чтобы не жрать CPU
                    if s.last.elapsed() >= Duration::from_millis(12) {
                        s.frame(hwnd);
                    }
                }
            });
        }
    }
}
