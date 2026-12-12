//! Fixtures-only `FOXY_HEADLESS=1`: test runs stay out of the user's way. The panel never activates, has no taskbar
//! button and sits off-screen, yet keeps rendering so PrintWindow(PW_RENDERFULLCONTENT) can capture it.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GWL_EXSTYLE, GetClientRect, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, HWND_BOTTOM, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

pub fn enabled() -> bool {
    std::env::var_os("FOXY_HEADLESS").is_some()
}

/// Shows the (still hidden) panel window off-screen, behind everything, as a no-activate tool window.
pub fn show_offscreen(title: &str, client: (f32, f32)) {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> windows::core::BOOL {
        unsafe { (*(out.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(each), LPARAM(&mut all as *mut _ as isize));
    }
    for h in all {
        let mut buf = [0u16; 64];
        let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
        if String::from_utf16_lossy(&buf[..n]) != title {
            continue;
        }
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let ex = (ex & !WS_EX_APPWINDOW.0) | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
            // A hidden GPUI window still has its CW_USEDEFAULT size: give it a client of exactly `client` logical px.
            let scale = GetDpiForWindow(h) as f32 / 96.;
            let (mut w, mut c) = (RECT::default(), RECT::default());
            let _ = GetWindowRect(h, &mut w);
            let _ = GetClientRect(h, &mut c);
            let fw = (w.right - w.left) - c.right + (client.0 * scale).round() as i32;
            let fh = (w.bottom - w.top) - c.bottom + (client.1 * scale).round() as i32;
            let _ = SetWindowPos(h, Some(HWND_BOTTOM), -20000, -20000, fw, fh, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }
}
