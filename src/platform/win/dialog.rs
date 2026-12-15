
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GetLastError, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IDNO, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST, MB_YESNO,
    MessageBoxW, PostMessageW, WM_COMMAND,
};
use windows::core::PCWSTR;

use super::wide;
use crate::confirm::{ConfirmOutcome, ConfirmRequest, Confirmer};

pub struct DialogConfirmer;

static SEQ: AtomicU64 = AtomicU64::new(1);

pub fn dialog_caption(n: u64) -> String {
    format!("deskd: approve action #{n}")
}

pub fn dialog_body(req: &ConfirmRequest) -> String {
    format!(
        "{client} (via {transport}) wants deskd to do this on your desktop:\n\n\
         {summary}\n\n\
         Tool: {tool}\nArguments:\n{args}\n\n\
         Allow it? No is the default. Unanswered after {secs} s counts as No.\n\
         The kill-switch hotkey or the tray menu pauses deskd.",
        client = req.client,
        transport = req.transport,
        summary = req.summary,
        tool = req.tool,
        args = req.args_pretty,
        secs = req.timeout.as_secs()
    )
}

impl Confirmer for DialogConfirmer {
    fn confirm(&self, req: &ConfirmRequest) -> ConfirmOutcome {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let caption = dialog_caption(n);
        let body = dialog_body(req);
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        {
            let (done, timed_out, caption, timeout) = (done.clone(), timed_out.clone(), caption.clone(), req.timeout);
            thread::spawn(move || {
                let deadline = Instant::now() + timeout;
                while Instant::now() < deadline {
                    if done.load(Ordering::SeqCst) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                let wcap = wide(&caption);
                let class = wide("#32770");
                for _ in 0..100 {
                    if done.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Ok(h) = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(wcap.as_ptr())) } {
                        timed_out.store(true, Ordering::SeqCst);
                        let _ = unsafe { PostMessageW(Some(h), WM_COMMAND, WPARAM(IDNO.0 as usize), LPARAM(0)) };
                        return;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            });
        }
        let wbody = wide(&body);
        let wcap = wide(&caption);
        let r = unsafe {
            MessageBoxW(
                None,
                PCWSTR(wbody.as_ptr()),
                PCWSTR(wcap.as_ptr()),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND | MB_SYSTEMMODAL,
            )
        };
        let err = unsafe { GetLastError() };
        done.store(true, Ordering::SeqCst);
        if r == IDYES {
            ConfirmOutcome::Approved
        } else if r == IDNO {
            if timed_out.load(Ordering::SeqCst) { ConfirmOutcome::TimedOut } else { ConfirmOutcome::Declined }
        } else if r.0 == 0 {
            ConfirmOutcome::Unavailable(format!("MessageBoxW failed (error {})", err.0))
        } else {
            ConfirmOutcome::Declined
        }
    }
}
