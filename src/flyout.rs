// Своё меню трея в духе Windows 11
use std::{cell::Cell, mem, ptr, sync::atomic::Ordering};
use windows_sys::Win32::{
    Foundation::*, Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute}, Graphics::Gdi::*, System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::Controls::MARGINS, UI::Shell::ShellExecuteW, UI::Input::KeyboardAndMouse::*, UI::WindowsAndMessaging::*,
};

use crate::{settings, wide, DRIFT, FLAKES, ON_TOP};

#[derive(Clone, Copy, PartialEq)]
enum Item { More(&'static [Entry]), Amount(usize), Height(usize), Desktop, Autostart, About, Exit, Line }

// пункт, значок, подпись, клавиши
type Entry = (Item, &'static str, &'static str, &'static str);

// версия берётся из Cargo.toml при сборке
const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const REPO: &str = "https://github.com/qwayki/SnowDesktop";

const MAIN: &[Entry] = &[
    (Item::More(AMOUNTS), "\u{E9CA}", "Количество снега", ""),
    (Item::More(HEIGHTS), "\u{E74A}", "Высота сугробов", ""),
    (Item::Desktop, "\u{E7F4}", "Только на рабочем столе", "Ctrl+Alt+D"),
    (Item::Line, "", "", ""),
    (Item::Autostart, "\u{E768}", "Запускать с Windows", ""),
    (Item::Line, "", "", ""),
    (Item::About, "", "SnowDesktop", VERSION),
    (Item::Exit, "\u{E7E8}", "Выход", ""),
];
const AMOUNTS: &[Entry] = &[
    (Item::Amount(60), "", "Мало", ""),
    (Item::Amount(120), "", "Обычно", ""),
    (Item::Amount(240), "", "Много", ""),
];
const HEIGHTS: &[Entry] = &[
    (Item::Height(14), "", "Низкие", ""),
    (Item::Height(26), "", "Средние", ""),
    (Item::Height(45), "", "Высокие", ""),
];
// размеры при 100% масштабе
const WIDTH: i32 = 310;
const SUB_WIDTH: i32 = 160;
const ROW: i32 = 32;
const LINE: i32 = 9;
const PAD: i32 = 4;
const MOUSE_LEAVE: u32 = 0x02A3;

// что подсвечено в меню [0] и подменю [1]
thread_local!(static HOVER: Cell<[usize; 2]> = Cell::new([usize::MAX; 2]));
thread_local!(static CHILD: Cell<HWND> = Cell::new(ptr::null_mut()));
// пункты открытого подменю
thread_local!(static SUB: Cell<&'static [Entry]> = Cell::new(AMOUNTS));
thread_local!(static ACRYLIC: Cell<bool> = Cell::new(false));

unsafe fn px(v: i32) -> i32 {
    let dc = GetDC(ptr::null_mut());
    let dpi = GetDeviceCaps(dc, LOGPIXELSX as _);
    ReleaseDC(ptr::null_mut(), dc);
    v * dpi / 96
}

// подменю это окно с владельцем
unsafe fn level(hwnd: HWND) -> usize {
    !GetWindow(hwnd, GW_OWNER).is_null() as usize
}

fn items(level: usize) -> &'static [Entry] {
    if level == 0 { MAIN } else { SUB.get() }
}

// верх и низ пункта
unsafe fn row(list: &[Entry], n: usize) -> (i32, i32) {
    let height = |i: Item| px(if i == Item::Line { LINE } else { ROW });
    let top = px(PAD) + list[..n].iter().map(|i| height(i.0)).sum::<i32>();
    (top, top + height(list[n].0))
}

unsafe fn hit(list: &[Entry], y: i32) -> usize {
    (0..list.len())
        .find(|&n| list[n].0 != Item::Line && (row(list, n).0..row(list, n).1).contains(&y))
        .unwrap_or(usize::MAX)
}

fn checked(item: Item) -> bool {
    match item {
        Item::Amount(n) => FLAKES.load(Ordering::Relaxed) == n,
        Item::Height(n) => DRIFT.load(Ordering::Relaxed) == n,
        Item::Desktop => !ON_TOP.load(Ordering::Relaxed),
        Item::Autostart => settings::autostart(),
        _ => false,
    }
}

// кладём цвет 0xRRGGBB с прозрачностью a поверх пикселя (premultiplied)
fn blend(p: &mut u32, rgb: u32, a: u32) {
    let src = 0xFF00_0000 | rgb;
    *p = [0, 8, 16, 24].iter().fold(0, |out, &s| {
        out | (((src >> s & 255) * a + (*p >> s & 255) * (255 - a)) / 255) << s
    });
}

// официальный Invertocat (github.com/logos), прозрачность 64x64
const GITHUB: &[u8; 64 * 64] = include_bytes!("github.a8");

// рисует знак в квадрате side с центром (cx, cy), усредняя пиксели оригинала
fn logo(buf: &mut [u32], w: i32, cx: i32, cy: i32, side: i32, rgb: u32) {
    for y in 0..side {
        for x in 0..side {
            let span = |v: i32| (v * 64 / side) as usize..((v + 1) * 64 / side).max(v * 64 / side + 1) as usize;
            let (mut sum, mut n) = (0, 0);
            for sy in span(y) {
                for sx in span(x) {
                    sum += GITHUB[sy * 64 + sx] as u32;
                    n += 1;
                }
            }
            let i = (cy - side / 2 + y) * w + cx - side / 2 + x;
            blend(&mut buf[i as usize], rgb, sum / n);
        }
    }
}

unsafe fn font(name: &str, size: i32) -> HFONT {
    // сглаживание без ClearType: яркость пикселя станет прозрачностью буквы
    CreateFontW(-px(size), 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, ANTIALIASED_QUALITY as _, 0, wide(name).as_ptr())
}

unsafe fn dib(screen: HDC, w: i32, h: i32) -> (HDC, HBITMAP, &'static mut [u32]) {
    let mut info: BITMAPINFO = mem::zeroed();
    info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = w;
    info.bmiHeader.biHeight = -h;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let dc = CreateCompatibleDC(screen);
    let mut bits = ptr::null_mut();
    let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
    SelectObject(dc, bmp);
    (dc, bmp, std::slice::from_raw_parts_mut(bits.cast(), (w * h) as usize))
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = mem::zeroed();
    let screen = BeginPaint(hwnd, &mut ps);
    let mut all: RECT = mem::zeroed();
    GetClientRect(hwnd, &mut all);
    let (w, h) = (all.right, all.bottom);
    let (dc, bmp, buf) = dib(screen, w, h);
    // здесь буквы рисуются белым по чёрному
    let (mask_dc, mask_bmp, mask) = dib(screen, w, h);
    SetBkMode(mask_dc, TRANSPARENT as _);
    SetTextColor(mask_dc, 0xFFFFFF);

    let light = settings::light_theme();
    // основной цвет, серый, акцент, фон без акрила
    let [fg, dim, accent, solid] = if light {
        [0x1A1A1A, 0x5C5C5C, 0x005FB8, 0xF9F9F9]
    } else {
        [0xFFFFFF, 0xA8A8A8, 0x60CDFF, 0x2C2C2C]
    };
    // с акрилом фон прозрачный, и сквозь него видно размытие
    buf.fill(if ACRYLIC.get() { 0 } else { 0xFF00_0000 | solid });

    let label = font("Segoe UI Variable Text", 14);
    let small = font("Segoe UI Variable Text", 12);
    let icons = font("Segoe MDL2 Assets", 16);
    let old_font = SelectObject(mask_dc, label);

    let level = level(hwnd);
    let list = items(level);
    let mut inks: Vec<(RECT, u32)> = Vec::new();
    for (n, &(item, icon, name, keys)) in list.iter().enumerate() {
        let (top, bottom) = row(list, n);
        if item == Item::Line {
            let y = (top + bottom) / 2;
            for x in 0..w {
                blend(&mut buf[(y * w + x) as usize], fg, 24);
            }
            continue;
        }
        let open = matches!(item, Item::More(sub) if sub == SUB.get()) && !CHILD.get().is_null();
        if HOVER.get()[level] == n || open {
            // скруглённая подсветка со сглаженными углами
            let (l, r, rad) = (px(PAD) as f32, (w - px(PAD)) as f32, px(4) as f32);
            for y in top + 1..bottom - 1 {
                for x in px(PAD)..w - px(PAD) {
                    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                    let dx = (l + rad - cx).max(cx - (r - rad)).max(0.0);
                    let dy = ((top + 1) as f32 + rad - cy).max(cy - ((bottom - 1) as f32 - rad)).max(0.0);
                    let cover = (rad + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
                    blend(&mut buf[(y * w + x) as usize], fg, (cover * 20.0) as u32);
                }
            }
        }
        let mut put = |s: &str, left: i32, right: i32, f: HFONT, color: u32, align: u32| {
            let mut r = RECT { left, top, right, bottom };
            SelectObject(mask_dc, f);
            DrawTextW(mask_dc, wide(s).as_ptr(), -1, &mut r, align | DT_VCENTER | DT_SINGLELINE);
            inks.push((r_of(left, top, right, bottom), color));
        };
        // включённая настройка показывает галочку вместо значка
        let (icon, color) = if checked(item) { ("\u{E73E}", accent) } else { (icon, fg) };
        put(icon, px(12), px(36), icons, color, DT_CENTER);
        if item == Item::About {
            // знак GitHub не перекрашиваем: белый на тёмной теме, чёрный на светлой
            logo(buf, w, px(24), (top + bottom) / 2, px(16), if light { 0x000000 } else { 0xFFFFFF });
        }
        let more = matches!(item, Item::More(_));
        let right = if more { w - px(36) } else if keys.is_empty() { w } else { w - px(86) };
        put(name, px(44), right, label, fg, DT_LEFT);
        if more {
            put("\u{E76C}", w - px(34), w - px(12), small_icons(), dim, DT_CENTER);
        } else if !keys.is_empty() {
            put(keys, w - px(86), w - px(14), small, dim, DT_RIGHT);
        }
    }
    GdiFlush();
    for (r, color) in inks {
        for y in r.top..r.bottom.min(h) {
            for x in r.left.max(0)..r.right.min(w) {
                let i = (y * w + x) as usize;
                blend(&mut buf[i], color, mask[i] >> 8 & 255);
            }
        }
    }
    BitBlt(screen, 0, 0, w, h, dc, 0, 0, SRCCOPY);
    SelectObject(mask_dc, old_font);
    for f in [label, small, icons] {
        DeleteObject(f);
    }
    DeleteDC(dc);
    DeleteDC(mask_dc);
    DeleteObject(bmp);
    DeleteObject(mask_bmp);
    EndPaint(hwnd, &ps);
}

fn r_of(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT { left, top, right, bottom }
}

// стрелка подменю мельче остальных значков
unsafe fn small_icons() -> HFONT {
    thread_local!(static FONT: Cell<HFONT> = Cell::new(ptr::null_mut()));
    if FONT.get().is_null() {
        FONT.set(font("Segoe MDL2 Assets", 10));
    }
    FONT.get()
}

unsafe fn choose(snow: HWND, item: Item) {
    match item {
        Item::Amount(n) => {
            FLAKES.store(n, Ordering::Relaxed);
            settings::save("flakes", n as u32);
        }
        Item::Height(n) => {
            DRIFT.store(n, Ordering::Relaxed);
            settings::save("drift", n as u32);
        }
        Item::Desktop => crate::toggle_layer(snow),
        Item::Autostart => settings::set_autostart(!settings::autostart()),
        Item::About => {
            ShellExecuteW(ptr::null_mut(), wide("open").as_ptr(), wide(REPO).as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL);
        }
        Item::Exit => PostQuitMessage(0),
        Item::More(_) | Item::Line => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let level = level(hwnd);
    let list = items(level);
    let y = (lp >> 16) as i16 as i32;
    let hover = |n| {
        let mut h = HOVER.get();
        if h[level] != n {
            h[level] = n;
            HOVER.set(h);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    };
    match msg {
        WM_PAINT => paint(hwnd),
        WM_MOUSEMOVE => {
            let n = hit(list, y);
            hover(n);
            if level == 0 && n < list.len() {
                let child = CHILD.get();
                let wanted = match list[n].0 {
                    Item::More(sub) => Some(sub),
                    _ => None,
                };
                // ушли с пункта: старое подменю закрываем
                if !child.is_null() && wanted != Some(SUB.get()) {
                    DestroyWindow(child);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                if let Some(sub) = wanted {
                    if CHILD.get().is_null() {
                        SUB.set(sub);
                        submenu(hwnd, row(list, n).0);
                    }
                }
            }
            let mut t = TRACKMOUSEEVENT { cbSize: mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut t);
        }
        MOUSE_LEAVE => hover(usize::MAX),
        WM_LBUTTONUP => {
            let n = hit(list, y);
            if n < list.len() && !matches!(list[n].0, Item::More(_)) {
                let snow = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND;
                // подменю закроется вместе с владельцем
                DestroyWindow(if level == 0 { hwnd } else { GetWindow(hwnd, GW_OWNER) });
                choose(snow, list[n].0);
            }
        }
        // подменю не забирает фокус у меню
        WM_MOUSEACTIVATE if level == 1 => return MA_NOACTIVATE as LRESULT,
        // клик мимо или Esc закрывают меню
        WM_ACTIVATE if wp & 0xFFFF == 0 => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            DestroyWindow(hwnd);
        }
        WM_DESTROY if level == 1 => CHILD.set(ptr::null_mut()),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

#[repr(C)]
struct Accent { state: u32, flags: u32, color: u32, animation: u32 }

#[repr(C)]
struct Attribute { id: u32, data: *mut Accent, size: usize }

// недокументированная функция user32, зато оттенок и прозрачность свои
unsafe fn acrylic(hwnd: HWND) -> bool {
    let user32 = GetModuleHandleW(wide("user32.dll").as_ptr());
    let Some(f) = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr()) else {
        return false;
    };
    let f: unsafe extern "system" fn(HWND, *mut Attribute) -> BOOL = mem::transmute(f);
    // цвет 0xAABBGGRR: чем меньше первые два знака, тем прозрачнее
    let color = if settings::light_theme() { 0x30F9F9F9 } else { 0x30202020 };
    let mut accent = Accent { state: 4, flags: 2, color, animation: 0 };
    let mut attr = Attribute { id: 19, data: &mut accent, size: mem::size_of::<Accent>() };
    f(hwnd, &mut attr) != 0
}

unsafe fn create(owner: HWND, snow: HWND, x: i32, y: i32, w: i32, h: i32) -> HWND {
    let instance = GetModuleHandleW(ptr::null());
    let class = wide("snow-menu");
    let mut wc: WNDCLASSW = mem::zeroed();
    wc.lpfnWndProc = Some(proc);
    wc.hInstance = instance;
    wc.lpszClassName = class.as_ptr();
    wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
    RegisterClassW(&wc); // повторная регистрация просто ничего не делает

    // без заголовка, иначе снег примет меню за обычное окно
    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class.as_ptr(), ptr::null(), WS_POPUP, x, y, w, h,
        owner, ptr::null_mut(), instance, ptr::null());
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, snow as isize);
    let set = |attr: u32, value: u32| DwmSetWindowAttribute(hwnd, attr, (&value as *const u32).cast(), 4);
    set(20, !settings::light_theme() as u32); // тёмный оттенок
    set(33, 2); // скруглённые углы с тенью
    // если акрил не включился, фон останется сплошным
    ACRYLIC.set(acrylic(hwnd));
    let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    DwmExtendFrameIntoClientArea(hwnd, &margins);
    hwnd
}

unsafe fn size(list: &[Entry], width: i32) -> (i32, i32) {
    (px(width), row(list, list.len() - 1).1 + px(PAD))
}

unsafe fn work_area() -> RECT {
    let mut work: RECT = mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
    work
}

unsafe fn submenu(menu: HWND, top: i32) {
    let mut r: RECT = mem::zeroed();
    GetWindowRect(menu, &mut r);
    let work = work_area();
    let (w, h) = size(SUB.get(), SUB_WIDTH);
    // справа от меню, а если не влезает, слева
    let x = if r.right + w <= work.right { r.right - px(2) } else { r.left - w + px(2) };
    let y = (r.top + top - px(PAD)).min(work.bottom - h);
    let snow = GetWindowLongPtrW(menu, GWLP_USERDATA) as HWND;
    let hwnd = create(menu, snow, x, y, w, h);
    CHILD.set(hwnd);
    HOVER.set([HOVER.get()[0], usize::MAX]);
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
}

pub unsafe fn open(snow: HWND) {
    let mut c = POINT { x: 0, y: 0 };
    GetCursorPos(&mut c);
    let work = work_area();
    let (w, h) = size(MAIN, WIDTH);
    let gap = px(8);
    let x = (c.x - w / 2).min(work.right - w - gap).max(work.left + gap);
    let y = (c.y.min(work.bottom) - h - gap).max(work.top + gap);
    HOVER.set([usize::MAX; 2]);
    let hwnd = create(ptr::null_mut(), snow, x, y, w, h);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
}
