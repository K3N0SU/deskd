pub mod acl;
pub mod dialog;
pub mod tray;
pub mod uia;
mod ocr;

use std::collections::HashMap;
use std::ffi::c_void;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, ROP_CODE, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, SendInput, VIRTUAL_KEY, VkKeyScanW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_MINIMIZE, SW_RESTORE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursorPos, SetForegroundWindow, SetWindowPos, ShowWindow,
};
use windows::core::BOOL;

use super::*;
use crate::image::Image;
use crate::keys::Key;

const CF_UNICODETEXT: u32 = 13;
const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_LOCALE: u32 = 16;

pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub(crate) fn hwnd(id: u64) -> HWND {
    HWND(id as usize as *mut c_void)
}

pub(crate) fn id_of(h: HWND) -> u64 {
    h.0 as usize as u64
}

fn werr(what: &str, e: windows::core::Error) -> String {
    format!("{what} failed: {}", e.message())
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn check_window(id: u64) -> PResult<HWND> {
    let h = hwnd(id);
    if id == 0 || !unsafe { IsWindow(Some(h)) }.as_bool() {
        return Err(format!("no window with id {id} (it may have closed; call list_windows again)"));
    }
    Ok(h)
}

fn rect_of(r: RECT) -> Rect {
    Rect { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top }
}

fn window_rect(h: HWND) -> PResult<RECT> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.map_err(|e| werr("GetWindowRect", e))?;
    Ok(r)
}

fn frame_rect(h: HWND) -> PResult<RECT> {
    let mut r = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if ok.is_ok() && r.right > r.left { Ok(r) } else { window_rect(h) }
}

fn is_cloaked(h: HWND) -> bool {
    let mut v: u32 = 0;
    let ok = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut v as *mut u32 as *mut c_void, 4) };
    ok.is_ok() && v != 0
}

fn window_title(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h);
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(hp, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(hp);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

unsafe extern "system" fn collect_windows(h: HWND, lp: LPARAM) -> BOOL {
    let v = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
    v.push(h);
    BOOL(1)
}

fn top_level_windows() -> PResult<Vec<HWND>> {
    let mut v: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(collect_windows), LPARAM(&mut v as *mut Vec<HWND> as isize)) }
        .map_err(|e| werr("EnumWindows", e))?;
    Ok(v)
}

struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut c_void,
    w: i32,
    h: i32,
}

impl Dib {
    fn new(screen: HDC, w: i32, h: i32) -> PResult<Self> {
        if w <= 0 || h <= 0 || (w as i64) * (h as i64) > 400_000_000 {
            return Err(format!("unreasonable capture size {w}x{h}"));
        }
        unsafe {
            let dc = CreateCompatibleDC(Some(screen));
            if dc.is_invalid() {
                return Err("CreateCompatibleDC failed".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,                     biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(werr("CreateDIBSection", e));
                }
            };
            let old = SelectObject(dc, bmp.into());
            Ok(Self { dc, bmp, old, bits, w, h })
        }
    }

    fn to_image(&self) -> Image {
        let n = (self.w * self.h * 4) as usize;
        let src = unsafe { std::slice::from_raw_parts(self.bits as *const u8, n) };
        let mut rgba = Vec::with_capacity(n);
        for px in src.chunks_exact(4) {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        Image::new(self.w as u32, self.h as u32, rgba)
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct ScreenDc(HDC);

impl ScreenDc {
    fn get() -> PResult<Self> {
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() { Err("GetDC failed".into()) } else { Ok(Self(dc)) }
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

fn capture_screen_rect(x: i32, y: i32, w: i32, h: i32) -> PResult<Image> {
    if w <= 0 || h <= 0 || w > 32_000 || h > 32_000 {
        return Err(format!("nothing to capture: area is {w}x{h} (is a display connected?)"));
    }
    let screen = ScreenDc::get()?;
    let dib = Dib::new(screen.0, w, h)?;
    unsafe { BitBlt(dib.dc, 0, 0, w, h, Some(screen.0), x, y, ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0)) }
        .map_err(|e| werr("BitBlt", e))?;
    Ok(dib.to_image())
}

fn crop(img: &Image, x: u32, y: u32, w: u32, h: u32) -> Image {
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for row in y..y + h {
        let start = ((row * img.width + x) * 4) as usize;
        out.extend_from_slice(&img.rgba[start..start + (w * 4) as usize]);
    }
    Image::new(w, h, out)
}

fn capture_window(h: HWND) -> PResult<Captured> {
    if unsafe { IsIconic(h) }.as_bool() {
        return Err("window is minimized; focus it first".into());
    }
    let wr = window_rect(h)?;
    let fr = frame_rect(h)?;
    let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
                    let virtualized = unsafe {
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        GetDpiForWindow(h) != dx
    };
    let (full, method) = if virtualized {
        (capture_screen_rect(wr.left, wr.top, ww, wh)?, "screen")
    } else {
        let screen = ScreenDc::get()?;
        let dib = Dib::new(screen.0, ww, wh)?;
                if unsafe { PrintWindow(h, dib.dc, PRINT_WINDOW_FLAGS(2)) }.as_bool() {
            (dib.to_image(), "print_window")
        } else {
            drop(dib);
            (capture_screen_rect(wr.left, wr.top, ww, wh)?, "screen")
        }
    };
        let cx = (fr.left - wr.left).clamp(0, ww) as u32;
    let cy = (fr.top - wr.top).clamp(0, wh) as u32;
    let cw = ((fr.right - fr.left) as u32).min(full.width - cx).max(1);
    let ch = ((fr.bottom - fr.top) as u32).min(full.height - cy).max(1);
    Ok(Captured { image: crop(&full, cx, cy, cw, ch), origin_x: fr.left, origin_y: fr.top, method })
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn send(inputs: &[INPUT]) -> PResult<()> {
    let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if n as usize != inputs.len() {
        return Err(format!(
            "SendInput injected {n} of {} events; input is blocked (secure desktop, lock screen, or a higher-integrity window in front)",
            inputs.len()
        ));
    }
    Ok(())
}

fn buttons(b: MouseButton) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match b {
        MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

fn set_cursor(x: i32, y: i32) -> PResult<()> {
    unsafe { SetCursorPos(x, y) }.map_err(|e| werr("SetCursorPos", e))
}

fn vk_for(k: Key) -> PResult<(u16, bool, u8)> {
    Ok(match k {
        Key::Ctrl => (0x11, false, 0),
        Key::Shift => (0x10, false, 0),
        Key::Alt => (0x12, false, 0),
        Key::Meta => (0x5B, true, 0),
        Key::Enter => (0x0D, false, 0),
        Key::Tab => (0x09, false, 0),
        Key::Escape => (0x1B, false, 0),
        Key::Backspace => (0x08, false, 0),
        Key::Delete => (0x2E, true, 0),
        Key::Insert => (0x2D, true, 0),
        Key::Home => (0x24, true, 0),
        Key::End => (0x23, true, 0),
        Key::PageUp => (0x21, true, 0),
        Key::PageDown => (0x22, true, 0),
        Key::Up => (0x26, true, 0),
        Key::Down => (0x28, true, 0),
        Key::Left => (0x25, true, 0),
        Key::Right => (0x27, true, 0),
        Key::Space => (0x20, false, 0),
        Key::PrintScreen => (0x2C, true, 0),
        Key::Pause => (0x13, false, 0),
        Key::CapsLock => (0x14, false, 0),
        Key::ContextMenu => (0x5D, true, 0),
        Key::F(n) => (0x70 + (n as u16 - 1), false, 0),
        Key::Char(c) => {
            let r = unsafe { VkKeyScanW(c as u16) };
            if r == -1 {
                return Err(format!("no key on the current keyboard layout produces {c:?}"));
            }
            ((r as u16) & 0xFF, false, ((r as u16) >> 8) as u8)
        }
    })
}

pub fn hotkey_parts(keys: &[Key]) -> PResult<(u32, u32)> {
    let mut mods = 0x4000u32;     let mut vk = None;
    for k in keys {
        match k {
            Key::Alt => mods |= 0x1,
            Key::Ctrl => mods |= 0x2,
            Key::Shift => mods |= 0x4,
            Key::Meta => mods |= 0x8,
            other => vk = Some(vk_for(*other)?.0 as u32),
        }
    }
    let vk = vk.ok_or("hotkey needs a non-modifier key")?;
    Ok((mods, vk))
}

unsafe extern "system" fn collect_monitor(m: HMONITOR, _dc: HDC, _r: *mut RECT, lp: LPARAM) -> BOOL {
    let v = unsafe { &mut *(lp.0 as *mut Vec<HMONITOR>) };
    v.push(m);
    BOOL(1)
}

fn monitors() -> PResult<Vec<MonitorInfo>> {
    let mut hs: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut hs as *mut Vec<HMONITOR> as isize));
    }
    let mut out = Vec::new();
    for (i, m) in hs.into_iter().enumerate() {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let ok = unsafe { GetMonitorInfoW(m, &mut info.monitorInfo as *mut MONITORINFO) }.as_bool();
        if !ok {
            continue;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
        let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
        out.push(MonitorInfo {
            index: i as u32,
            name: String::from_utf16_lossy(&info.szDevice[..end]),
            primary: info.monitorInfo.dwFlags & 1 != 0,
            bounds: rect_of(info.monitorInfo.rcMonitor),
            work_area: rect_of(info.monitorInfo.rcWork),
            dpi: dx,
            scale: dx as f64 / 96.0,
        });
    }
    Ok(out)
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> PResult<Self> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Self);
            }
            sleep(Duration::from_millis(25));
        }
        Err("clipboard is busy (another program has it open)".into())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub struct WindowsPlatform;

impl WindowsPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl Platform for WindowsPlatform {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn capture(&self, target: CaptureTarget) -> PResult<Captured> {
        match target {
            CaptureTarget::Screen => {
                let (x, y, w, h) = unsafe {
                    (
                        GetSystemMetrics(SM_XVIRTUALSCREEN),
                        GetSystemMetrics(SM_YVIRTUALSCREEN),
                        GetSystemMetrics(SM_CXVIRTUALSCREEN),
                        GetSystemMetrics(SM_CYVIRTUALSCREEN),
                    )
                };
                let image = capture_screen_rect(x, y, w, h)?;
                Ok(Captured { image, origin_x: x, origin_y: y, method: "screen" })
            }
            CaptureTarget::Window(id) => capture_window(check_window(id)?),
            CaptureTarget::Region(r) => {
                if r.width <= 0 || r.height <= 0 {
                    return Err("region must have a positive size".into());
                }
                let image = capture_screen_rect(r.x, r.y, r.width, r.height)?;
                Ok(Captured { image, origin_x: r.x, origin_y: r.y, method: "screen" })
            }
        }
    }

    fn list_windows(&self) -> PResult<Vec<WindowInfo>> {
        let fg = unsafe { GetForegroundWindow() };
        let mut names: HashMap<u32, String> = HashMap::new();
        let mut out = Vec::new();
        for h in top_level_windows()? {
            unsafe {
                if !IsWindowVisible(h).as_bool() || is_cloaked(h) {
                    continue;
                }
            }
            let title = window_title(h);
            if title.is_empty() {
                continue;
            }
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            let process = names
                .entry(pid)
                .or_insert_with(|| process_path(pid).map(|p| file_name(&p)).unwrap_or_default())
                .clone();
            let bounds = frame_rect(h).map(rect_of).unwrap_or(Rect { x: 0, y: 0, width: 0, height: 0 });
            out.push(WindowInfo {
                id: id_of(h),
                title,
                pid,
                process,
                bounds,
                minimized: unsafe { IsIconic(h) }.as_bool(),
                maximized: unsafe { IsZoomed(h) }.as_bool(),
                foreground: h == fg,
            });
        }
        Ok(out)
    }

    fn foreground_window(&self) -> Option<u64> {
        let h = unsafe { GetForegroundWindow() };
        if h.is_invalid() { None } else { Some(id_of(h)) }
    }

    fn focus_window(&self, id: u64) -> PResult<bool> {
        let h = check_window(id)?;
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let fg = GetForegroundWindow();
            let me = GetCurrentThreadId();
            let fg_thread = if fg.is_invalid() { 0 } else { GetWindowThreadProcessId(fg, None) };
                                    let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
            let _ = BringWindowToTop(h);
            let _ = SetForegroundWindow(h);
            if attached {
                let _ = AttachThreadInput(me, fg_thread, false);
            }
            sleep(Duration::from_millis(50));
            Ok(GetForegroundWindow() == h)
        }
    }

    fn move_window(&self, id: u64, x: i32, y: i32) -> PResult<Rect> {
        let h = check_window(id)?;
        unsafe {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
        }
                                for _ in 0..3 {
            let (wr, fr) = (window_rect(h)?, frame_rect(h)?);
            if fr.left == x && fr.top == y {
                break;
            }
            let (nx, ny) = (wr.left + (x - fr.left), wr.top + (y - fr.top));
            unsafe { SetWindowPos(h, None, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) }
                .map_err(|e| werr("SetWindowPos", e))?;
        }
        frame_rect(h).map(rect_of)
    }

    fn resize_window(&self, id: u64, width: i32, height: i32) -> PResult<Rect> {
        let h = check_window(id)?;
        unsafe {
            if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
        }
        for _ in 0..3 {
            let (wr, fr) = (window_rect(h)?, frame_rect(h)?);
            let (fw, fh) = (fr.right - fr.left, fr.bottom - fr.top);
            if fw == width && fh == height {
                break;
            }
            let (nw, nh) = ((wr.right - wr.left) + (width - fw), (wr.bottom - wr.top) + (height - fh));
            unsafe { SetWindowPos(h, None, 0, 0, nw, nh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }
                .map_err(|e| werr("SetWindowPos", e))?;
        }
        frame_rect(h).map(rect_of)
    }

    fn minimize_window(&self, id: u64) -> PResult<()> {
        let h = check_window(id)?;
        unsafe {
            let _ = ShowWindow(h, SW_MINIMIZE);
        }
        Ok(())
    }

    fn cursor_position(&self) -> PResult<(i32, i32)> {
        let mut p = POINT::default();
        unsafe { GetCursorPos(&mut p) }.map_err(|e| werr("GetCursorPos", e))?;
        Ok((p.x, p.y))
    }

    fn mouse_move(&self, x: i32, y: i32) -> PResult<()> {
        set_cursor(x, y)
    }

    fn mouse_click(&self, at: Option<(i32, i32)>, button: MouseButton, count: u32) -> PResult<()> {
        if let Some((x, y)) = at {
            set_cursor(x, y)?;
            sleep(Duration::from_millis(15));
        }
        let (down, up) = buttons(button);
        for i in 0..count {
            if i > 0 {
                sleep(Duration::from_millis(40));
            }
            send(&[mouse_input(down, 0), mouse_input(up, 0)])?;
        }
        Ok(())
    }

    fn mouse_drag(&self, from: (i32, i32), to: (i32, i32), button: MouseButton, guard: Guard) -> PResult<()> {
        let (down, up) = buttons(button);
        set_cursor(from.0, from.1)?;
        sleep(Duration::from_millis(20));
        send(&[mouse_input(down, 0)])?;
        let dist = (((to.0 - from.0) as f64).hypot((to.1 - from.1) as f64)) as i32;
        let steps = (dist / 15).clamp(5, 60);
        let mut result = Ok(());
        for i in 1..=steps {
            if let Err(e) = guard() {
                result = Err(e);
                break;
            }
            let x = from.0 + (to.0 - from.0) * i / steps;
            let y = from.1 + (to.1 - from.1) * i / steps;
            if let Err(e) = set_cursor(x, y) {
                result = Err(e);
                break;
            }
            sleep(Duration::from_millis(10));
        }
                let released = send(&[mouse_input(up, 0)]);
        result.and(released)
    }

    fn mouse_scroll(&self, at: Option<(i32, i32)>, dx: i32, dy: i32) -> PResult<()> {
        if let Some((x, y)) = at {
            set_cursor(x, y)?;
            sleep(Duration::from_millis(15));
        }
        let mut inputs = Vec::new();
        if dy != 0 {
            inputs.push(mouse_input(MOUSEEVENTF_WHEEL, dy * 120));
        }
        if dx != 0 {
            inputs.push(mouse_input(MOUSEEVENTF_HWHEEL, dx * 120));
        }
        send(&inputs)
    }

    fn type_text(&self, text: &str, guard: Guard) -> PResult<usize> {
        let mut typed = 0usize;
        let chars: Vec<char> = text.chars().filter(|c| *c != '\r').collect();
        for chunk in chars.chunks(16) {
            guard()?;
            let mut inputs = Vec::new();
            for &c in chunk {
                match c {
                    '\n' => {
                        inputs.push(key_input(0x0D, 0, KEYBD_EVENT_FLAGS(0)));
                        inputs.push(key_input(0x0D, 0, KEYEVENTF_KEYUP));
                    }
                    '\t' => {
                        inputs.push(key_input(0x09, 0, KEYBD_EVENT_FLAGS(0)));
                        inputs.push(key_input(0x09, 0, KEYEVENTF_KEYUP));
                    }
                    _ => {
                        let mut units = [0u16; 2];
                        for u in c.encode_utf16(&mut units).iter() {
                            inputs.push(key_input(0, *u, KEYEVENTF_UNICODE));
                            inputs.push(key_input(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                        }
                    }
                }
            }
            send(&inputs)?;
            typed += chunk.len();
            sleep(Duration::from_millis(15));
        }
        Ok(typed)
    }

    fn key_combo(&self, keys: &[Key]) -> PResult<()> {
        let mut seq: Vec<(u16, bool)> = Vec::new();
        for k in keys {
            let (vk, ext, shift_state) = vk_for(*k)?;
                        if shift_state & 1 != 0 && !keys.contains(&Key::Shift) {
                seq.push((0x10, false));
            }
            seq.push((vk, ext));
        }
        let flags = |ext: bool, up: bool| {
            let mut f = KEYBD_EVENT_FLAGS(0);
            if ext {
                f |= KEYEVENTF_EXTENDEDKEY;
            }
            if up {
                f |= KEYEVENTF_KEYUP;
            }
            f
        };
        let mut inputs: Vec<INPUT> = seq.iter().map(|&(vk, ext)| key_input(vk, 0, flags(ext, false))).collect();
        inputs.extend(seq.iter().rev().map(|&(vk, ext)| key_input(vk, 0, flags(ext, true))));
        send(&inputs)
    }

    fn ui_tree(&self, id: u64, max_depth: u32, max_nodes: u32) -> PResult<UiTree> {
        uia::tree(check_window(id)?, max_depth, max_nodes)
    }

    fn ui_find(&self, id: u64, query: &UiQuery, limit: usize) -> PResult<(Vec<UiNode>, bool)> {
        uia::find_all(check_window(id)?, query, limit)
    }

    fn ui_act(&self, id: u64, query: &UiQuery, action: &UiAction) -> PResult<UiActResult> {
        let h = check_window(id)?;
        uia::act(h, query, action, &|x, y| self.mouse_click(Some((x, y)), MouseButton::Left, 1))
    }

    fn ui_element_at(&self, x: i32, y: i32) -> PResult<UiNode> {
        uia::element_at(x, y)
    }

    fn ui_interactive(&self, id: u64, max_nodes: u32) -> PResult<Vec<UiNode>> {
        uia::interactive(check_window(id)?, max_nodes)
    }

    fn monitors(&self) -> PResult<Vec<MonitorInfo>> {
        monitors()
    }

    fn ocr(&self, image: &Image, language: Option<&str>) -> PResult<OcrText> {
        ocr::recognize(image, language)
    }

    fn clipboard_get(&self) -> PResult<ClipboardState> {
        let _g = ClipboardGuard::open()?;
        unsafe {
            let mut count = 0u32;
            let mut text_only = true;
            let mut f = EnumClipboardFormats(0);
            while f != 0 {
                count += 1;
                if ![CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT, CF_LOCALE].contains(&f) {
                    text_only = false;
                }
                f = EnumClipboardFormats(f);
            }
            let mut text = None;
            if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
                if let Ok(hdata) = GetClipboardData(CF_UNICODETEXT) {
                    let hg = HGLOBAL(hdata.0);
                    let p = GlobalLock(hg) as *const u16;
                    if !p.is_null() {
                        let max = GlobalSize(hg) / 2;
                        let slice = std::slice::from_raw_parts(p, max);
                        let end = slice.iter().position(|&c| c == 0).unwrap_or(max);
                        text = Some(String::from_utf16_lossy(&slice[..end]));
                        let _ = GlobalUnlock(hg);
                    }
                }
            }
            Ok(ClipboardState { text, format_count: count, text_only })
        }
    }

    fn clipboard_set(&self, text: &str) -> PResult<()> {
        let data: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let _g = ClipboardGuard::open()?;
        unsafe {
            EmptyClipboard().map_err(|e| werr("EmptyClipboard", e))?;
            let hg = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2).map_err(|e| werr("GlobalAlloc", e))?;
            let p = GlobalLock(hg) as *mut u16;
            if p.is_null() {
                let _ = GlobalFree(Some(hg));
                return Err("GlobalLock failed".into());
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(hg);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hg.0))) {
                let _ = GlobalFree(Some(hg));
                return Err(werr("SetClipboardData", e));
            }
                    }
        Ok(())
    }

    fn list_processes(&self) -> PResult<Vec<ProcessInfo>> {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(|e| werr("CreateToolhelp32Snapshot", e))?;
            let mut out = Vec::new();
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snap, &mut e).is_ok();
            while ok {
                let end = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push(ProcessInfo {
                    pid: e.th32ProcessID,
                    parent_pid: e.th32ParentProcessID,
                    name: String::from_utf16_lossy(&e.szExeFile[..end]),
                    threads: e.cntThreads,
                });
                ok = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
            Ok(out)
        }
    }
}
