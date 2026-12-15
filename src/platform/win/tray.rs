use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, RegisterHotKey};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, ShellExecuteW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, HICON, ICONINFO, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SW_SHOWNORMAL, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CONTEXTMENU, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

use super::wide;
use crate::audit::{AuditEntry, AuditLog};
use crate::control::Control;

const WM_TRAY: u32 = WM_APP + 1;
const WM_SHUTDOWN: u32 = WM_APP + 2;
static UI_HWND: AtomicUsize = AtomicUsize::new(0);
const HOTKEY_ID: i32 = 0x4B53; const CMD_TOGGLE: usize = 1;
const CMD_LOG: usize = 2;
const CMD_FOLDER: usize = 3;
const CMD_QUIT: usize = 4;

pub struct UiOptions {
    pub control: Arc<Control>,
    pub audit: Option<Arc<AuditLog>>,
    pub audit_path: PathBuf,
    pub config_dir: PathBuf,
    pub tray: bool,
        pub hotkey: Option<(u32, u32, String)>,
    pub mode: String,
}

#[derive(Debug, Clone)]
pub struct UiStatus {
    pub tray_added: bool,
    pub hotkey_registered: bool,
    pub hotkey_error: Option<String>,
}

struct State {
    opts: UiOptions,
    hwnd: HWND,
    icon_active: HICON,
    icon_paused: HICON,
    taskbar_created: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub fn start(opts: UiOptions) -> UiStatus {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("deskd-ui".into())
        .spawn(move || run(opts, tx))
        .expect("spawn UI thread");
    rx.recv().unwrap_or(UiStatus { tray_added: false, hotkey_registered: false, hotkey_error: Some("UI thread failed".into()) })
}

fn make_icon(r: u8, g: u8, b: u8) -> HICON {
    const S: i32 = 16;
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: S,
                biHeight: -S,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        let px = std::slice::from_raw_parts_mut(bits as *mut u8, (S * S * 4) as usize);
        for y in 0..S {
            for x in 0..S {
                let (dx, dy) = (x as f32 - 7.5, y as f32 - 7.5);
                let d = (dx * dx + dy * dy).sqrt();
                let a = (7.5 - d).clamp(0.0, 1.0);
                let i = ((y * S + x) * 4) as usize;
                                px[i] = (b as f32 * a) as u8;
                px[i + 1] = (g as f32 * a) as u8;
                px[i + 2] = (r as f32 * a) as u8;
                px[i + 3] = (255.0 * a) as u8;
            }
        }
        let mask = CreateBitmap(S, S, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

fn tip_text(paused: bool, mode: &str) -> String {
    format!("deskd ({mode}): {}", if paused { "PAUSED" } else { "active" })
}

fn notify(st: &State, msg: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) -> bool {
    let paused = st.opts.control.is_paused();
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: st.hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: if paused { st.icon_paused } else { st.icon_active },
        ..Default::default()
    };
    let tip: Vec<u16> = tip_text(paused, &st.opts.mode).encode_utf16().collect();
    let n = tip.len().min(nid.szTip.len() - 1);
    nid.szTip[..n].copy_from_slice(&tip[..n]);
    unsafe { Shell_NotifyIconW(msg, &nid) }.as_bool()
}

fn set_paused(st: &State, paused: bool, source: &str) {
    st.opts.control.set_paused(paused);
    eprintln!("deskd: {} ({source})", if paused { "PAUSED" } else { "resumed" });
    if let Some(a) = &st.opts.audit {
        let mut e = AuditEntry::event(if paused { "paused" } else { "resumed" });
        e.detail = Some(format!("via {source}"));
        a.record(e);
    }
    if st.opts.tray {
        notify(st, NIM_MODIFY);
    }
}

fn open(target: &str, args: Option<&str>) {
    let t = wide(target);
    let a = args.map(wide);
    let op = wide("open");
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(t.as_ptr()),
            a.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn show_menu(st: &State) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let paused = st.opts.control.is_paused();
        let toggle = wide(if paused { "Resume" } else { "Pause (kill switch)" });
        let log = wide("Open audit log");
        let folder = wide("Open config folder");
        let quit = wide("Quit deskd");
        let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE, PCWSTR(toggle.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, CMD_LOG, PCWSTR(log.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, CMD_FOLDER, PCWSTR(folder.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, PCWSTR(quit.as_ptr()));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(st.hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, None, st.hwnd, None);
        let _ = PostMessageW(Some(st.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match cmd.0 as usize {
            CMD_TOGGLE => set_paused(st, !paused, "tray menu"),
            CMD_LOG => open("notepad.exe", Some(&st.opts.audit_path.to_string_lossy())),
            CMD_FOLDER => open(&st.opts.config_dir.to_string_lossy(), None),
            CMD_QUIT => {
                notify(st, NIM_DELETE);
                if let Some(a) = &st.opts.audit {
                    a.record(AuditEntry::event("quit"));
                }
                std::process::exit(0);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let handled = STATE.with(|s| {
        let s = s.borrow();
        let Some(st) = s.as_ref() else { return false };
        match msg {
            WM_HOTKEY if wp.0 as i32 == HOTKEY_ID => {
                set_paused(st, !st.opts.control.is_paused(), "hotkey");
                true
            }
            WM_TRAY => {
                let ev = (lp.0 & 0xFFFF) as u32;
                if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                    show_menu(st);
                } else if ev == WM_LBUTTONDBLCLK {
                    set_paused(st, !st.opts.control.is_paused(), "tray double-click");
                }
                true
            }
            WM_SHUTDOWN => {
                if st.opts.tray {
                    notify(st, NIM_DELETE);
                }
                unsafe { PostQuitMessage(0) };
                true
            }
            m if m == st.taskbar_created && st.opts.tray => {
                notify(st, NIM_ADD);
                true
            }
            _ => false,
        }
    });
    if handled { LRESULT(0) } else { unsafe { DefWindowProcW(h, msg, wp, lp) } }
}

fn run(opts: UiOptions, tx: mpsc::Sender<UiStatus>) {
    unsafe {
        let hinst = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let class = wide("deskd_ui_window");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title = wide("deskd");
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = tx.send(UiStatus {
                    tray_added: false,
                    hotkey_registered: false,
                    hotkey_error: Some(format!("CreateWindowExW failed: {}", e.message())),
                });
                return;
            }
        };
        let tb = wide("TaskbarCreated");
        let taskbar_created = RegisterWindowMessageW(PCWSTR(tb.as_ptr()));

        let mut status = UiStatus { tray_added: false, hotkey_registered: false, hotkey_error: None };
        if let Some((mods, vk, label)) = &opts.hotkey {
            match RegisterHotKey(Some(hwnd), HOTKEY_ID, HOT_KEY_MODIFIERS(*mods), *vk) {
                Ok(()) => status.hotkey_registered = true,
                Err(e) => status.hotkey_error = Some(format!("{label}: {}", e.message())),
            }
        }
        opts.control.set_hotkey_registered(status.hotkey_registered);
        let tray = opts.tray;
        let st = State {
            hwnd,
            icon_active: make_icon(46, 160, 67),
            icon_paused: make_icon(200, 40, 40),
            taskbar_created,
            opts,
        };
        if tray {
            status.tray_added = notify(&st, NIM_ADD);
        }
        st.opts.control.set_tray_active(status.tray_added);
        STATE.with(|s| *s.borrow_mut() = Some(st));
        UI_HWND.store(hwnd.0 as usize, Ordering::SeqCst);
        let _ = tx.send(status);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn shutdown() {
    let h = UI_HWND.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut std::ffi::c_void)), WM_SHUTDOWN, WPARAM(0), LPARAM(0));
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}
