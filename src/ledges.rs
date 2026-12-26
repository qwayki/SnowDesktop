// Снег на верхних кромках обычных окон
use std::{collections::HashMap, mem};
use windows_sys::Win32::{Foundation::*, Graphics::Dwm::*, UI::WindowsAndMessaging::*};

const MAX: f32 = 14.0;

struct Win { hwnd: HWND, rect: RECT, ledge: bool, cover: bool, zoomed: bool }

// что лежало на окне в прошлом кадре
pub struct Saved { pub age: f32, pub left: i32, pub top: i32, pub snow: Vec<f32>, energy: f32, last: (i32, i32) }

pub struct Ledge { pub age: f32, pub left: i32, pub top: i32, pub snow: Vec<f32>, pub open: Vec<bool>, key: isize, moved: (i32, i32), energy: f32, last: (i32, i32) }

unsafe extern "system" fn collect(hwnd: HWND, lp: LPARAM) -> BOOL {
    let list = &mut *(lp as *mut Vec<Win>);
    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return 1;
    }
    // скрытые UWP-окна и окна с других рабочих столов
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4);
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    // наш снег и чужие прозрачные оверлеи не считаются окнами
    if cloaked != 0 || ex & WS_EX_TRANSPARENT != 0 {
        return 1;
    }
    let mut r: RECT = mem::zeroed();
    let size = mem::size_of::<RECT>() as u32;
    if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&mut r as *mut RECT).cast(), size) < 0 {
        GetWindowRect(hwnd, &mut r);
    }
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let fullscreen = r.top <= 0 && r.bottom >= screen_h;
    let ledge = IsZoomed(hwnd) == 0 && !fullscreen && ex & WS_EX_TOOLWINDOW == 0
        && GetWindowTextLengthW(hwnd) > 0 && r.right - r.left >= 150 && r.top > 10;
    // окно, поверх которого снег надо приглушить (не панель задач и не рабочий стол)
    let cover = hwnd != GetShellWindow() && ex & WS_EX_TOOLWINDOW == 0 && GetWindowTextLengthW(hwnd) > 0;
    let zoomed = IsZoomed(hwnd) != 0;
    list.push(Win { hwnd, rect: r, ledge, cover, zoomed });
    1
}

// окна идут сверху вниз по z-порядку, поэтому всё раньше в списке перекрывает
// второе значение: снег окон, которые закрыли, свернули или развернули
// третье: окна, поверх которых снег приглушаем, и развёрнуты ли они
pub fn scan(store: &mut HashMap<isize, Saved>) -> (Vec<Ledge>, Vec<Saved>, Vec<(RECT, bool)>) {
    let mut wins: Vec<Win> = Vec::new();
    unsafe { EnumWindows(Some(collect), &mut wins as *mut _ as LPARAM) };
    let mut out = Vec::new();
    for (n, win) in wins.iter().enumerate().filter(|(_, w)| w.ledge) {
        // снег привязан к самому окну, даже если часть уехала за экран
        let (left, right, top) = (win.rect.left, win.rect.right, win.rect.top);
        if right <= left {
            continue;
        }
        let width = (right - left) as usize;
        let mut open = vec![true; width];
        for above in &wins[..n] {
            let a = above.rect;
            if a.top < top && a.bottom >= top || a.top == top {
                let from = (a.left - left).clamp(0, width as i32) as usize;
                let to = (a.right - left).clamp(0, width as i32) as usize;
                open[from..to.max(from)].fill(false);
            }
        }
        let key = win.hwnd as isize;
        let mut old = store.remove(&key).unwrap_or(Saved { age: 0.0, left, top, snow: Vec::new(), energy: 0.0, last: (0, 0) });
        old.snow.resize(width, 0.0);
        let moved = (left - old.left, top - old.top);
        out.push(Ledge { age: old.age, left, top, snow: old.snow, open, key, moved, energy: old.energy, last: old.last });
    }
    let covers = wins.iter().filter(|w| w.cover).map(|w| (w.rect, w.zoomed)).collect();
    (out, store.drain().map(|(_, s)| s).collect(), covers)
}

// полноэкранная игра или видео: активное окно закрывает весь монитор
pub fn fullscreen(screen_w: i32, screen_h: i32) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut class = [0u16; 64];
        let len = GetClassNameW(hwnd, class.as_mut_ptr(), 64) as usize;
        let name = String::from_utf16_lossy(&class[..len]);
        // оболочка Windows (превью на панели задач, Alt+Tab, Пуск) открывает окна на весь экран
        const SHELL: [&str; 6] = ["WorkerW", "Progman", "XamlExplorerHostIslandWindow", "MultitaskingViewFrame", "ForegroundStaging", "Windows.UI.Core.CoreWindow"];
        if hwnd.is_null() || hwnd == GetShellWindow() || SHELL.contains(&name.as_str()) {
            return false;
        }
        // развёрнутое окно с заголовком это не полный экран
        if IsZoomed(hwnd) != 0 && GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION {
            return false;
        }
        let mut r: RECT = mem::zeroed();
        GetWindowRect(hwnd, &mut r);
        r.left <= 0 && r.top <= 0 && r.right >= screen_w && r.bottom >= screen_h
    }
}

impl Ledge {
    // трясут ли окно: если да, отдаёт слетевший снег и горизонтальный толчок
    pub fn shake(&mut self, dt: f32) -> Option<(Vec<f32>, f32)> {
        self.energy = (self.energy - 1.5 * dt).max(0.0);
        let (dx, dy) = self.moved;
        if dx * dx + dy * dy < 16 {
            return None;
        }
        // разворот: движение против предыдущего
        let turned = dx * self.last.0 + dy * self.last.1 < 0;
        self.last = self.moved;
        if !turned {
            return None;
        }
        self.energy += 1.0;
        if self.energy < 2.0 {
            return None;
        }
        // каждый взмах сбрасывает половину
        for v in &mut self.snow {
            *v *= 0.5;
        }
        Some((self.snow.clone(), (dx as f32 * 8.0).clamp(-150.0, 150.0)))
    }

    // true, если снежинка легла на это окно
    pub fn catch(&mut self, x: f32, from: f32, to: f32, grow: f32) -> bool {
        let col = x as i32 - self.left;
        if col < 0 || col as usize >= self.snow.len() || !self.open[col as usize] {
            return false;
        }
        let surface = self.top as f32 - self.snow[col as usize];
        if from >= surface || to < surface {
            return false;
        }
        for d in -7i32..=7 {
            let i = (col + d).clamp(0, self.snow.len() as i32 - 1) as usize;
            // к краям окна сугроб тоньше
            let edge = (i.min(self.snow.len() - 1 - i) as f32 / 12.0).min(1.0) * MAX;
            let bump = grow * (1.0 - (d as f32 / 8.0).powi(2));
            self.snow[i] = (self.snow[i] + bump).min(edge.max(2.0));
        }
        true
    }

    pub fn save(self, store: &mut HashMap<isize, Saved>) {
        store.insert(self.key, Saved { age: self.age, left: self.left, top: self.top, snow: self.snow, energy: self.energy, last: self.last });
    }
}
