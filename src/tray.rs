// Значок в трее и его меню
use std::{mem, ptr, sync::atomic::Ordering};
use windows_sys::Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::Shell::*, UI::WindowsAndMessaging::*};

use crate::{FLAKES, ON_TOP};

const CLICK: u32 = WM_APP;
const EXIT: usize = 1;
const DESKTOP: usize = 2;
const AMOUNTS: [(usize, &str); 3] = [(60, "Мало снега"), (120, "Обычно"), (240, "Много")];

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// значок рисуем той же снежинкой, что падает по экрану
unsafe fn icon() -> HICON {
    let size = GetSystemMetrics(SM_CXSMICON);
    let s = crate::sprite((size - 3) as f32 / 2.0, 0, 0);
    let pixels: Vec<u8> = s.a.iter().flat_map(|&a| [255, 190, 110, a.saturating_mul(2)]).collect();
    let mask = vec![0u8; (s.side * s.side) as usize];
    CreateIcon(ptr::null_mut(), s.side, s.side, 1, 32, mask.as_ptr(), pixels.as_ptr())
}

unsafe fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = mem::zeroed();
    d.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d
}

// отдельное невидимое окно: само окно снега на весь экран и не берёт фокус
pub unsafe fn add(snow: HWND) -> HWND {
    let instance = GetModuleHandleW(ptr::null());
    let class = wide("snow-tray");
    let mut wc: WNDCLASSW = mem::zeroed();
    wc.lpfnWndProc = Some(proc);
    wc.hInstance = instance;
    wc.lpszClassName = class.as_ptr();
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0,
        ptr::null_mut(), ptr::null_mut(), instance, ptr::null());
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, snow as isize);

    let mut d = data(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = CLICK;
    d.hIcon = icon();
    for (to, from) in d.szTip.iter_mut().zip(wide("SnowDesktop")) {
        *to = from;
    }
    Shell_NotifyIconW(NIM_ADD, &d);
    hwnd
}

pub unsafe fn remove(hwnd: HWND) {
    Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
}

unsafe fn menu(hwnd: HWND) {
    let snow = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND;
    let menu = CreatePopupMenu();
    let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    for (count, name) in AMOUNTS {
        AppendMenuW(menu, check(FLAKES.load(Ordering::Relaxed) == count), count, wide(name).as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(menu, check(!ON_TOP.load(Ordering::Relaxed)), DESKTOP, wide("Только на рабочем столе\tCtrl+Alt+D").as_ptr());
    AppendMenuW(menu, MF_STRING, EXIT, wide("Выход\tCtrl+Alt+S").as_ptr());

    let mut c = POINT { x: 0, y: 0 };
    GetCursorPos(&mut c);
    // без этого меню не закроется по клику мимо
    SetForegroundWindow(hwnd);
    // пока меню открыто, главный цикл стоит: кадры гоним по таймеру
    SetTimer(hwnd, 1, 16, None);
    let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, c.x, c.y, 0, hwnd, ptr::null()) as usize;
    KillTimer(hwnd, 1);
    DestroyMenu(menu);

    match id {
        EXIT => PostQuitMessage(0),
        DESKTOP => crate::toggle_layer(snow),
        0 => {}
        count => FLAKES.store(count, Ordering::Relaxed),
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        CLICK if matches!(lp as u32, WM_LBUTTONUP | WM_RBUTTONUP) => menu(hwnd),
        WM_TIMER => crate::tick(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
