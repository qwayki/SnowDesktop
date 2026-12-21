// настройки и автозапуск живут в реестре текущего пользователя
use std::{mem, os::windows::ffi::OsStrExt, ptr};
use windows_sys::Win32::System::Registry::*;

use crate::wide;

const APP: &str = "Software\\SnowDesktop";
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const NAME: &str = "SnowDesktop";

pub fn load(name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = mem::size_of::<u32>() as u32;
    let err = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, wide(APP).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD,
            ptr::null_mut(), (&mut value as *mut u32).cast(), &mut size)
    };
    (err == 0).then_some(value)
}

pub fn save(name: &str, value: u32) {
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, wide(APP).as_ptr(), wide(name).as_ptr(), REG_DWORD,
            (&value as *const u32).cast(), mem::size_of::<u32>() as u32);
    }
}

// путь к этому exe в кавычках, как его ждёт Run
fn command() -> Vec<u16> {
    let exe = std::env::current_exe().unwrap_or_default();
    [b'"' as u16].into_iter().chain(exe.as_os_str().encode_wide()).chain([b'"' as u16, 0]).collect()
}

// галочка стоит, только если автозапуск ведёт именно на этот exe
pub fn autostart() -> bool {
    let mut buf = [0u16; 1024];
    let mut size = mem::size_of_val(&buf) as u32;
    let err = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), wide(NAME).as_ptr(), RRF_RT_REG_SZ,
            ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size)
    };
    err == 0 && buf[..size as usize / 2] == command()[..]
}

pub fn set_autostart(on: bool) {
    let (key, name) = (wide(RUN), wide(NAME));
    unsafe {
        if on {
            let cmd = command();
            RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, cmd.as_ptr().cast(), (cmd.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
        }
    }
}

// тема панели задач: меню красим так же
pub fn light_theme() -> bool {
    let mut value = 0u32;
    let mut size = 4u32;
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let err = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), wide("SystemUsesLightTheme").as_ptr(), RRF_RT_REG_DWORD,
            ptr::null_mut(), (&mut value as *mut u32).cast(), &mut size)
    };
    err == 0 && value == 1
}
