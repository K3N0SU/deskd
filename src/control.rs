
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub struct Control {
    paused: AtomicBool,
    hotkey_registered: AtomicBool,
    tray_active: AtomicBool,
}

impl Control {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn toggle(&self) -> bool {
        !self.paused.fetch_xor(true, Ordering::SeqCst)
    }

    pub fn hotkey_registered(&self) -> bool {
        self.hotkey_registered.load(Ordering::SeqCst)
    }

    pub fn set_hotkey_registered(&self, v: bool) {
        self.hotkey_registered.store(v, Ordering::SeqCst);
    }

    pub fn tray_active(&self) -> bool {
        self.tray_active.load(Ordering::SeqCst)
    }

    pub fn set_tray_active(&self, v: bool) {
        self.tray_active.store(v, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_flips_state() {
        let c = Control::new();
        assert!(!c.is_paused());
        assert!(c.toggle());
        assert!(c.is_paused());
        assert!(!c.toggle());
        assert!(!c.is_paused());
    }
}
