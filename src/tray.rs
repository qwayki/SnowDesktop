// Значок в трее и его меню
use std::{mem, ptr};
use windows_sys::Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::Shell::*, UI::WindowsAndMessaging::*};

use crate::{flyout, wide};

const CLICK: u32 = WM_APP;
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
    show(hwnd);
    hwnd
}

unsafe fn show(hwnd: HWND) {
    let mut d = data(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = CLICK;
    d.hIcon = icon();
    for (to, from) in d.szTip.iter_mut().zip(wide("SnowDesktop")) {
        *to = from;
    }
    Shell_NotifyIconW(NIM_ADD, &d);
    // трей хранит свою копию значка
    DestroyIcon(d.hIcon);
}

pub unsafe fn remove(hwnd: HWND) {
    Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        CLICK if matches!(lp as u32, WM_LBUTTONUP | WM_RBUTTONUP) => {
            // без этого меню может не получить фокус
            SetForegroundWindow(hwnd);
            flyout::open(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as HWND);
        }
        // проводник перезапустился: возвращаем значок
        _ if msg == RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) => show(hwnd),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
