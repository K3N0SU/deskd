use super::*;

pub struct Unsupported;

fn no<T>() -> PResult<T> {
    Err(format!("not implemented on {}", std::env::consts::OS))
}

impl Platform for Unsupported {
    fn name(&self) -> &'static str {
        "unsupported"
    }
    fn capture(&self, _: CaptureTarget) -> PResult<Captured> { no() }
    fn list_windows(&self) -> PResult<Vec<WindowInfo>> { no() }
    fn foreground_window(&self) -> Option<u64> { None }
    fn focus_window(&self, _: u64) -> PResult<bool> { no() }
    fn move_window(&self, _: u64, _: i32, _: i32) -> PResult<Rect> { no() }
    fn resize_window(&self, _: u64, _: i32, _: i32) -> PResult<Rect> { no() }
    fn minimize_window(&self, _: u64) -> PResult<()> { no() }
    fn cursor_position(&self) -> PResult<(i32, i32)> { no() }
    fn mouse_move(&self, _: i32, _: i32) -> PResult<()> { no() }
    fn mouse_click(&self, _: Option<(i32, i32)>, _: MouseButton, _: u32) -> PResult<()> { no() }
    fn mouse_drag(&self, _: (i32, i32), _: (i32, i32), _: MouseButton, _: Guard) -> PResult<()> { no() }
    fn mouse_scroll(&self, _: Option<(i32, i32)>, _: i32, _: i32) -> PResult<()> { no() }
    fn type_text(&self, _: &str, _: Guard) -> PResult<usize> { no() }
    fn key_combo(&self, _: &[Key]) -> PResult<()> { no() }
    fn ui_tree(&self, _: u64, _: u32, _: u32) -> PResult<UiTree> { no() }
    fn ui_find(&self, _: u64, _: &UiQuery, _: usize) -> PResult<(Vec<UiNode>, bool)> { no() }
    fn ui_act(&self, _: u64, _: &UiQuery, _: &UiAction) -> PResult<UiActResult> { no() }
    fn ui_element_at(&self, _: i32, _: i32) -> PResult<UiNode> { no() }
    fn ui_interactive(&self, _: u64, _: u32) -> PResult<Vec<UiNode>> { no() }
    fn monitors(&self) -> PResult<Vec<MonitorInfo>> { no() }
    fn ocr(&self, _: &Image, _: Option<&str>) -> PResult<OcrText> { no() }
    fn clipboard_get(&self) -> PResult<ClipboardState> { no() }
    fn clipboard_set(&self, _: &str) -> PResult<()> { no() }
    fn list_processes(&self) -> PResult<Vec<ProcessInfo>> { no() }
}
