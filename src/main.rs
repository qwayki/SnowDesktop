#![windows_subsystem = "windows"]

mod flyout;
mod ledges;
mod settings;
mod tray;

use std::{cell::RefCell, collections::HashMap, mem, ptr, sync::atomic::{AtomicBool, AtomicUsize, Ordering}, time::{Duration, Instant}};
use windows_sys::Win32::{
    Foundation::*, Graphics::Dwm::DwmFlush, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
    System::Threading::CreateMutexW, UI::Input::KeyboardAndMouse::*, UI::WindowsAndMessaging::*,
};

// Крутилки
const COUNT: usize = 240; // максимум; сколько падает сейчас, выбирается в трее
const WIND: f32 = 5.0;
const CORNER: f32 = 8.0; // радиус скругления окон в Windows 11
const DRIFT_GROW: f32 = 2.2; // сколько добавляет одна снежинка
const OVER_WINDOW: f32 = 0.5; // сколько снега остаётся поверх обычного окна
const OVER_MAXIMIZED: f32 = 0.25; // и поверх развёрнутого на весь экран

fn put(buf: &mut [u32], w: i32, h: i32, x: i32, y: i32, a: f32) {
    if x >= 0 && y >= 0 && x < w && y < h {
        let p = &mut buf[(y * w + x) as usize];
        let a = a as u32;
        if a > *p >> 24 {
            *p = a * 0x0101_0101; // белый с premultiplied alpha
        }
    }
}

// круглая мягкая точка
fn dot(buf: &mut [u32], w: i32, h: i32, x: f32, y: f32, r: f32, alpha: f32) {
    for py in (y - r - 1.0) as i32..=(y + r + 1.0) as i32 {
        for px in (x - r - 1.0) as i32..=(x + r + 1.0) as i32 {
            let d = (px as f32 + 0.5 - x).hypot(py as f32 + 0.5 - y);
            put(buf, w, h, px, py, (r + 0.5 - d).clamp(0.0, 1.0) * alpha);
        }
    }
}

// низ рабочей области: там, где начинается панель задач снизу
fn work_floor(screen_h: i32) -> i32 {
    unsafe {
        let mut work: RECT = mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
        if work.bottom > 0 { work.bottom } else { screen_h }
    }
}

// один столбик сугроба: свет сверху-слева, синие тени в глубине, зерно и искры
fn drifts(buf: &mut [u32], w: i32, h: i32, left: i32, base: i32, soft: &[f32], open: Option<&[bool]>, dim: Option<&[f32]>, t: f32) {
    for (i, &height) in soft.iter().enumerate() {
        let x = left + i as i32;
        if x < 0 || x >= w || open.is_some_and(|o| !o[i]) {
            continue;
        }
        // склон, повёрнутый к свету, ярче, противоположный темнее
        let slope = (soft[(i + 4).min(soft.len() - 1)] - soft[i.saturating_sub(4)]).clamp(-4.0, 4.0) / 4.0;
        // у окон (open задан) снег огибает скруглённый угол и сходит на нет
        let (mut drop, mut height) = (0.0, height);
        if open.is_some() {
            let edge = i.min(soft.len() - 1 - i) as f32 + 0.5;
            if edge < CORNER {
                drop = CORNER - (CORNER * CORNER - (CORNER - edge).powi(2)).sqrt();
            }
            let k = (edge / (CORNER * 3.0)).min(1.0);
            height *= k * (2.0 - k);
        }
        // под окном сугроб ниже и прозрачнее
        let k = dim.map_or(0.0, |d| d[i]);
        height *= shrink(k);
        let bottom = base as f32 + drop;
        let top = bottom - height;
        for y in (top.floor() as i32).max(0)..(bottom.ceil() as i32).min(h) {
            // доля пикселя между верхом и низом снега: края получаются гладкими
            let cover = (y as f32 + 1.0).min(bottom) - (y as f32).max(top);
            let a = cover.clamp(0.0, 1.0) * 245.0 * (1.0 - k);
            if a < 1.0 {
                continue;
            }
            let depth = y as f32 - top;
            // 0 у освещённой кромки, 1 в тени
            let shade = ((depth - 1.5) / 22.0 - slope * 0.25).clamp(0.0, 1.0);
            // зерно привязано к пикселю, поэтому не мельтешит
            let n = noise(x, y - base);
            let grain = (n % 13) as f32 - 6.0;
            let mut c = [255.0 - 85.0 * shade, 255.0 - 62.0 * shade, 255.0 - 22.0 * shade].map(|v| v + grain);
            if n % 211 == 0 {
                // искорка: коротко вспыхивает в своё время
                let glint = (t * 1.7 + (n >> 8) as f32 % 6.28).sin().max(0.0).powi(12);
                c = c.map(|v| v + (255.0 - v) * glint);
                if glint < 0.2 {
                    c = c.map(|v| v - 18.0);
                }
            }
            let [r, g, b] = c.map(|v| (v.clamp(0.0, 255.0) * a / 255.0) as u32);
            buf[(y * w + x) as usize] = (a as u32) << 24 | r << 16 | g << 8 | b;
        }
    }
}

// какая доля высоты сугроба остаётся видна под окном; k из under
fn shrink(k: f32) -> f32 {
    1.0 - 1.1 * k
}

fn noise(x: i32, y: i32) -> u32 {
    let n = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
    (n ^ (n >> 13)).wrapping_mul(1_274_126_177) >> 7
}

// среднее по соседям: острые зубцы превращаются в округлые горки
// два прохода; буферы переиспользуются, чтобы не выделять память каждый кадр
fn smooth(src: &[f32], tmp: &mut Vec<f32>, out: &mut Vec<f32>) {
    average(src, tmp);
    average(tmp, out);
}

// скользящая сумма: на столбец одно сложение и одно вычитание
fn average(src: &[f32], out: &mut Vec<f32>) {
    const R: usize = 7;
    let n = src.len();
    out.clear();
    let mut sum: f32 = src.iter().take(R).sum();
    for i in 0..n {
        if i + R < n {
            sum += src[i + R];
        }
        if i > R {
            sum -= src[i - R - 1];
        }
        let count = (i + R + 1).min(n) - i.saturating_sub(R);
        out.push(sum / count as f32);
    }
}

// осыпаем слишком крутые склоны; потоки считаются по значениям до осыпания,
// поэтому влево и вправо снег съезжает одинаково
fn settle(drift: &mut [f32]) {
    let mut carry = 0.0;
    for i in 0..drift.len().saturating_sub(1) {
        let diff = drift[i] - drift[i + 1];
        // коэффициент меньше 0.5, иначе соседние столбцы начинают дрожать
        let flow = (diff.abs() - 0.8).max(0.0) * 0.35 * diff.signum();
        drift[i] += carry - flow;
        carry = flow;
    }
    if let Some(last) = drift.last_mut() {
        *last += carry;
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

impl Flake {
    fn respawn(&mut self, w: f32) {
        self.y = -10.0;
        self.x = (self.x + self.phase * 997.0).rem_euclid(w);
    }
}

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

// снег, осыпающийся с окна: плотные комки и лёгкая пыль вокруг них
// life: сколько секунд ещё живёт пыль; у комка бесконечность
struct Clump { x: f32, y: f32, vx: f32, vy: f32, r: f32, amount: f32, drag: f32, life: f32 }

// снег с окна разваливается; kick задан, если окно встряхнули
fn crumble(clumps: &mut Vec<Clump>, snow: &[f32], left: i32, top: i32, w: i32, kick: Option<f32>) {
    for (i, part) in snow.chunks(3).enumerate() {
        let amount: f32 = part.iter().sum();
        let x = left + i as i32 * 3;
        // то, что было за краем экрана, не должно сыпаться у края
        if amount < 2.0 || x < 0 || x >= w {
            continue;
        }
        // разброс без генератора случайных чисел
        let n = noise(x, top);
        let r = |shift: u32| ((n >> shift) & 63) as f32 / 63.0;
        // стряхнутое стартует ниже кромки, чтобы не лечь обратно на то же окно
        let (y, vx, vy) = match kick {
            Some(kick) => (top as f32 + 2.0, kick, 20.0),
            None => (top as f32 - amount / 6.0, 0.0, -10.0),
        };
        // комок есть не в каждом столбике, иначе получается ровная строчка из шариков
        let solid = n % 3 == 0;
        if solid {
            clumps.push(Clump { x: x as f32, y: y + r(0) * 4.0, vx: vx + (r(6) - 0.5) * 40.0, vy: vy + r(12) * 50.0,
                r: 1.4 + r(18) * (amount / 14.0).min(2.6), amount: amount * 3.0, drag: 0.8, life: f32::INFINITY });
        }
        for k in 0..2 {
            let s = k * 7;
            clumps.push(Clump { x: x as f32 + r(s) * 3.0, y: y - r(s + 3) * 5.0, vx: vx * 0.6 + (r(s + 5) - 0.5) * 70.0, vy: vy + (r(s + 2) - 0.5) * 40.0,
                r: 0.5 + r(s + 4) * 0.9, amount: 0.0, drag: 4.0 + r(s + 1) * 4.0, life: 0.5 + r(s + 6) * 1.1 });
        }
    }
}

// комок: сверху белый, снизу в синеву, как сугроб
fn lump(buf: &mut [u32], w: i32, h: i32, x: f32, y: f32, r: f32, alpha: f32) {
    for py in (y - r - 1.0) as i32..=(y + r + 1.0) as i32 {
        for px in (x - r - 1.0) as i32..=(x + r + 1.0) as i32 {
            let d = (px as f32 + 0.5 - x).hypot(py as f32 + 0.5 - y);
            let a = (r + 0.5 - d).clamp(0.0, 1.0) * alpha;
            if px < 0 || py < 0 || px >= w || py >= h || a < 1.0 || a as u32 <= buf[(py * w + px) as usize] >> 24 {
                continue;
            }
            let shade = ((py as f32 + 0.5 - y) / r * 0.5 + 0.4).clamp(0.0, 1.0);
            let [cr, cg, cb] = [255.0 - 75.0 * shade, 255.0 - 52.0 * shade, 255.0 - 18.0 * shade].map(|v: f32| (v * a / 255.0) as u32);
            buf[(py * w + px) as usize] = (a as u32) << 24 | cr << 16 | cg << 8 | cb;
        }
    }
}

// картинка на весь экран, в которую рисуем
struct Surface { dc: HDC, bmp: HBITMAP, pixels: *mut u32 }

impl Surface {
    unsafe fn new(w: i32, h: i32) -> Option<Self> {
        let mut info: BITMAPINFO = mem::zeroed();
        info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(ptr::null_mut());
        let mut bits = ptr::null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bmp.is_null() {
            DeleteDC(dc);
            return None;
        }
        SelectObject(dc, bmp);
        Some(Self { dc, bmp, pixels: bits.cast() })
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            // сначала DC: пока битмап выбран в нём, он не удалится
            DeleteDC(self.dc);
            DeleteObject(self.bmp);
        }
    }
}

struct Snow {
    sprites: Vec<Sprite>,
    drift: Vec<f32>, // высота снега в каждом столбце
    floor: i32,      // верх панели задач
    cursor_x: i32,
    under: Vec<f32>, // какая доля нижнего сугроба убрана окном в этом столбце, 0..1
    windows: HashMap<isize, ledges::Saved>,
    clumps: Vec<Clump>,
    flakes: Vec<Flake>,
    surface: Surface,
    // рабочие буферы отрисовки
    tmp: Vec<f32>,
    soft: Vec<f32>,
    dim: Vec<f32>,
    grown: Vec<f32>,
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
        // в полноэкранном прячемся целиком и не тратим CPU
        let hide = ledges::fullscreen(w, h);
        unsafe {
            if hide == (IsWindowVisible(hwnd) != 0) {
                ShowWindow(hwnd, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
        }
        if hide {
            return;
        }
        let buf = unsafe { std::slice::from_raw_parts_mut(self.surface.pixels, (w * h) as usize) };
        buf.fill(0);

        // панель задач могли переставить на лету
        self.floor = work_floor(h);

        // если предел убавили, лишнее плавно тает
        let max = DRIFT.load(Ordering::Relaxed) as f32;
        for v in &mut self.drift {
            if *v > max {
                *v = (*v - 3.0 * dt).max(max);
            }
        }

        self.dig(max);
        settle(&mut self.drift);
        let (mut ledges, fallen, mut covers) = ledges::scan(&mut self.windows);
        // в режиме "за окнами" приглушать нечего
        if !ON_TOP.load(Ordering::Relaxed) {
            covers.clear();
        }
        // при развёрнутом окне приглушаем и над панелью задач, иначе снег пропадает на её краю
        for (r, zoomed) in &mut covers {
            if *zoomed && r.bottom > 0 && r.top < h {
                (r.top, r.bottom) = (i32::MIN, i32::MAX);
            }
        }
        // доля видимого снега в точке; окна идут сверху вниз, решает самое верхнее
        let visible = |x: f32, y: f32| {
            covers
                .iter()
                .find(|(r, _)| x >= r.left as f32 && x < r.right as f32 && y >= r.top as f32 && y < r.bottom as f32)
                .map_or(1.0, |&(_, zoomed)| if zoomed { OVER_MAXIMIZED } else { OVER_WINDOW })
        };
        for old in fallen {
            crumble(&mut self.clumps, &old.snow, old.left, old.top, w, None);
        }
        for l in &mut ledges {
            if let Some((snow, kick)) = l.shake(dt) {
                crumble(&mut self.clumps, &snow, l.left, l.top, w, Some(kick));
            }
        }
        self.fall_clumps(buf, &mut ledges, &visible, max, dt);
        // к новому значению подходим примерно за треть секунды, без скачков
        let step = dt / 0.3;
        for (x, k) in self.under.iter_mut().enumerate() {
            let target = 1.0 - visible(x as f32, self.floor as f32 - 2.0);
            *k += (target - *k).clamp(-step, step);
        }
        smooth(&self.under, &mut self.tmp, &mut self.dim);
        smooth(&self.drift, &mut self.tmp, &mut self.soft);
        drifts(buf, w, h, 0, self.floor, &self.soft, None, Some(&self.dim), t);
        for l in &mut ledges {
            // на открывшемся окне шапка вырастает, а не выскакивает
            l.age = (l.age + dt / 0.35).min(1.0);
            let k = l.age * l.age;
            self.grown.clear();
            self.grown.extend(l.snow.iter().map(|v| v * k));
            smooth(&self.grown, &mut self.tmp, &mut self.soft);
            drifts(buf, w, h, l.left, l.top, &self.soft, Some(&l.open), None, t);
        }

        self.fall_flakes(buf, &mut ledges, &visible, max, wind, t, dt);

        for l in ledges {
            l.save(&mut self.windows);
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
            UpdateLayeredWindow(hwnd, ptr::null_mut(), ptr::null(), &size, self.surface.dc, &src, 0, &blend, ULW_ALPHA);
        }
    }

    // мышка разгребает сугроб; клики не перехватываем, только смотрим на курсор
    fn dig(&mut self, max: f32) {
        let (w, _) = (self.w, self.h);
        let mut c = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut c) };
        let moved = c.x - self.cursor_x;
        self.cursor_x = c.x;
        if moved != 0 && c.x >= 0 && c.x < w && c.y < self.floor {
            let depth = (self.floor - c.y) as f32;
            // снег упирается: быстрый взмах только срезает верх, медленный сгребает всё
            let share = 0.3 / (1.0 + moved.abs() as f32 / 50.0);
            let mut dug = 0.0;
            for d in -20i32..=20 {
                let i = c.x + d;
                if i >= 0 && i < w {
                    // ямка круглая: по краям выше, чем под курсором
                    let keep = depth + (d as f32 / 20.0).powi(2) * 20.0;
                    let extra = (self.drift[i as usize] - keep / shrink(self.under[i as usize])).max(0.0) * share;
                    self.drift[i as usize] -= extra;
                    dug += extra;
                }
            }
            // выкопанное растёт валом впереди, а за краем экрана пропадает
            for d in 21..90 {
                let i = c.x + d * moved.signum();
                if i < 0 || i >= w {
                    dug = 0.0;
                }
                if dug <= 0.0 {
                    break;
                }
                let add = dug.min(max * 1.6 - self.drift[i as usize]).clamp(0.0, 5.0);
                self.drift[i as usize] += add;
                dug -= add;
            }
            // вал полон: лишнее остаётся под курсором
            if dug > 0.0 {
                let (from, to) = ((c.x - 20).max(0), (c.x + 21).min(w));
                for i in from..to {
                    self.drift[i as usize] += dug / (to - from) as f32;
                }
            }
        }
    }

    // комки, осыпающиеся с окон
    fn fall_clumps(&mut self, buf: &mut [u32], ledges: &mut [ledges::Ledge], visible: &dyn Fn(f32, f32) -> f32, max: f32, dt: f32) {
        let (w, h) = (self.w, self.h);
        let (drift, under, floor) = (&mut self.drift, &self.under, self.floor as f32);
        self.clumps.retain_mut(|c| {
            c.life -= dt;
            if c.life <= 0.0 {
                return false;
            }
            // сопротивление воздуха: пыль быстро тормозит и парит, комок падает
            let slow = (-c.drag * dt).exp();
            c.vx *= slow;
            c.vy = c.vy * slow + 600.0 * dt;
            let from = c.y;
            c.x += c.vx * dt;
            c.y += c.vy * dt;
            // по дороге вниз ложится на окна
            if c.vy > 0.0 && ledges.iter_mut().any(|l| l.catch(c.x, from, c.y, c.amount / 10.0)) {
                return false;
            }
            let col = (c.x as i32).clamp(0, w - 1);
            if c.y >= floor - drift[col as usize] * shrink(under[col as usize]) {
                // упал: размазываем по сугробу
                for d in -3..=3 {
                    let i = (col + d).clamp(0, w - 1) as usize;
                    drift[i] = (drift[i] + c.amount / 7.0).min(max.max(drift[i]));
                }
                return false;
            }
            // поверх окон осыпь приглушается так же, как снежинки
            let v = visible(c.x, c.y);
            let fade = (c.life / 0.5).min(1.0);
            let alpha = if c.amount > 0.0 { 240.0 } else { 170.0 } * fade * v;
            lump(buf, w, h, c.x, c.y, c.r, alpha);
            true
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn fall_flakes(&mut self, buf: &mut [u32], ledges: &mut [ledges::Ledge], visible: &dyn Fn(f32, f32) -> f32, max: f32, wind: f32, t: f32, dt: f32) {
        let (w, h) = (self.w, self.h);
        for f in self.flakes.iter_mut().take(FLAKES.load(Ordering::Relaxed)) {
            // дальние снежинки медленнее, мельче и бледнее
            let sway = (t * f.freq + f.phase).sin() * 14.0 * f.depth;
            f.x = (f.x + (wind * f.depth + sway) * dt).rem_euclid(w as f32);
            let from = f.y;
            f.y += (12.0 + 40.0 * f.depth) * dt;
            if ledges.iter_mut().any(|l| l.catch(f.x, from, f.y, DRIFT_GROW * f.depth)) {
                f.respawn(w as f32);
            }
            let col = (f.x as usize).min(self.drift.len() - 1);
            if f.y >= self.floor as f32 - self.drift[col] * shrink(self.under[col]) {
                // легла в сугроб: добавляем горку и запускаем снежинку сверху
                for d in -8i32..=8 {
                    let i = (col as i32 + d).clamp(0, w - 1) as usize;
                    let bump = DRIFT_GROW * f.depth * (1.0 - (d as f32 / 9.0).powi(2));
                    self.drift[i] = (self.drift[i] + bump).min(max.max(self.drift[i]));
                }
                f.respawn(w as f32);
            }
            // поверх окон и снежинок меньше, и они бледнее: при 0.25 каждая четвёртая
            let v = visible(f.x, f.y);
            if v < 1.0 && (f.phase * 100.0) as u32 % (1.0 / v).round() as u32 != 1 {
                continue;
            }
            let alpha = (60.0 + 120.0 * f.depth) * v;
            if f.depth < 0.45 {
                // дальние: мягкие точки
                let r = 0.8 + 2.4 * f.depth * f.depth;
                dot(buf, w, h, f.x, f.y, r, alpha);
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
    }

    // сменилось разрешение или основной монитор
    fn resize(&mut self, hwnd: HWND) {
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        if (w, h) == (self.w, self.h) {
            return;
        }
        let Some(surface) = (unsafe { Surface::new(w, h) }) else {
            // не вышло: попробуем на следующем кадре
            RESIZE.store(true, Ordering::Relaxed);
            return;
        };
        (self.surface, self.w, self.h) = (surface, w, h);
        self.drift.resize(w as usize, 0.0);
        self.under.resize(w as usize, 0.0);
        self.clumps.clear();
        for f in &mut self.flakes {
            f.x = f.x.rem_euclid(w as f32);
            f.y = f.y.min(f.y.rem_euclid(h as f32));
        }
        unsafe { SetWindowPos(hwnd, ptr::null_mut(), 0, 0, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
    }
}

static RESIZE: AtomicBool = AtomicBool::new(false);
static ON_TOP: AtomicBool = AtomicBool::new(true);
static FLAKES: AtomicUsize = AtomicUsize::new(120);
static DRIFT: AtomicUsize = AtomicUsize::new(26); // предельная высота нижнего сугроба, px

unsafe fn toggle_layer(hwnd: HWND) {
    let top = !ON_TOP.fetch_xor(true, Ordering::Relaxed);
    let z = if top { HWND_TOPMOST } else { HWND_BOTTOM };
    // из topmost вниз надо уходить в два шага
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    if !top {
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
    }
    SetWindowPos(hwnd, z, 0, 0, 0, 0, flags);
    settings::save("desktop_only", !top as u32);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn tick(hwnd: HWND) {
    SNOW.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            // на 120+ Гц рисуем не каждый кадр, чтобы не жрать CPU
            if s.last.elapsed() >= Duration::from_millis(12) {
                if RESIZE.swap(false, Ordering::Relaxed) {
                    s.resize(hwnd);
                }
                s.frame(hwnd);
            }
        }
    });
}

thread_local!(static SNOW: RefCell<Option<Snow>> = RefCell::new(None));

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Ctrl+Alt+D: поверх всех окон <-> только на рабочем столе
        WM_HOTKEY if wp == 2 => toggle_layer(hwnd),
        // пересоздаём буфер в главном цикле, а не посреди обработки сообщения
        WM_DISPLAYCHANGE => RESIZE.store(true, Ordering::Relaxed),
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

fn main() {
    unsafe {
        // вторая копия молча выходит
        CreateMutexW(ptr::null(), 0, wide("SnowDesktop.single").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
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

        let Some(surface) = Surface::new(w, h) else { return };
        if hwnd.is_null() {
            return;
        }

        let floor = work_floor(h);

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
            *s.borrow_mut() = Some(Snow { clumps: Vec::new(), windows: HashMap::new(), cursor_x: 0, under: vec![0.0; w as usize], drift: vec![0.0; w as usize], floor, sprites, flakes, surface, tmp: Vec::new(), soft: Vec::new(), dim: Vec::new(), grown: Vec::new(), w, h, start: now, last: now })
        });

        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        RegisterHotKey(hwnd, 2, MOD_CONTROL | MOD_ALT, b'D' as u32);

        let tray = tray::add(hwnd);

        // восстанавливаем выбор из прошлого запуска
        if let Some(count) = settings::load("flakes") {
            FLAKES.store(count as usize, Ordering::Relaxed);
        }
        if let Some(height) = settings::load("drift") {
            DRIFT.store(height as usize, Ordering::Relaxed);
        }
        if settings::load("desktop_only") == Some(1) {
            toggle_layer(hwnd);
        }

        let mut msg: MSG = mem::zeroed();
        loop {
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    tray::remove(tray);
                    return;
                }
                DispatchMessageW(&msg);
            }
            // ждём кадр монитора; если DWM не ответил, просто спим
            if DwmFlush() < 0 {
                std::thread::sleep(Duration::from_millis(15));
            }
            tick(hwnd);
        }
    }
}
