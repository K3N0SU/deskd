use std::sync::Mutex;

use super::*;

#[derive(Default)]
pub struct MockPlatform {
    pub calls: Mutex<Vec<String>>,
    pub clipboard: Mutex<Option<String>>,
}

impl MockPlatform {
    fn log(&self, s: impl Into<String>) {
        self.calls.lock().unwrap().push(s.into());
    }
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, width: w, height: h }
}

fn node(path: &str, name: &str, ct: &str, bounds: Rect) -> UiNode {
    UiNode {
        path: path.into(),
        name: name.into(),
        control_type: ct.into(),
        automation_id: String::new(),
        bounds,
        enabled: true,
        offscreen: false,
        children: vec![],
    }
}

impl Platform for MockPlatform {
    fn name(&self) -> &'static str {
        "mock"
    }
    fn capture(&self, t: CaptureTarget) -> PResult<Captured> {
        self.log(format!("capture {t:?}"));
        Ok(Captured { image: Image::new(40, 20, vec![200; 40 * 20 * 4]), origin_x: 0, origin_y: 0, method: "mock" })
    }
    fn list_windows(&self) -> PResult<Vec<WindowInfo>> {
        self.log("list_windows");
        Ok(vec![WindowInfo {
            id: 42,
            title: "Mock Window".into(),
            pid: 7,
            process: "mock.exe".into(),
            bounds: r(10, 20, 300, 200),
            minimized: false,
            maximized: false,
            foreground: true,
        }])
    }
    fn foreground_window(&self) -> Option<u64> {
        Some(42)
    }
    fn focus_window(&self, id: u64) -> PResult<bool> {
        self.log(format!("focus {id}"));
        Ok(true)
    }
    fn move_window(&self, id: u64, x: i32, y: i32) -> PResult<Rect> {
        self.log(format!("move {id} {x} {y}"));
        Ok(r(x, y, 300, 200))
    }
    fn resize_window(&self, id: u64, w: i32, h: i32) -> PResult<Rect> {
        self.log(format!("resize {id} {w} {h}"));
        Ok(r(0, 0, w, h))
    }
    fn minimize_window(&self, id: u64) -> PResult<()> {
        self.log(format!("minimize {id}"));
        Ok(())
    }
    fn cursor_position(&self) -> PResult<(i32, i32)> {
        Ok((5, 6))
    }
    fn mouse_move(&self, x: i32, y: i32) -> PResult<()> {
        self.log(format!("mouse_move {x} {y}"));
        Ok(())
    }
    fn mouse_click(&self, at: Option<(i32, i32)>, b: MouseButton, n: u32) -> PResult<()> {
        self.log(format!("click {at:?} {b:?} {n}"));
        Ok(())
    }
    fn mouse_drag(&self, f: (i32, i32), t: (i32, i32), b: MouseButton, g: Guard) -> PResult<()> {
        g()?;
        self.log(format!("drag {f:?} {t:?} {b:?}"));
        Ok(())
    }
    fn mouse_scroll(&self, at: Option<(i32, i32)>, dx: i32, dy: i32) -> PResult<()> {
        self.log(format!("scroll {at:?} {dx} {dy}"));
        Ok(())
    }
    fn type_text(&self, text: &str, g: Guard) -> PResult<usize> {
        g()?;
        self.log(format!("type {text}"));
        Ok(text.chars().count())
    }
    fn key_combo(&self, keys: &[Key]) -> PResult<()> {
        self.log(format!("keys {}", crate::keys::combo_label(keys)));
        Ok(())
    }
    fn ui_tree(&self, id: u64, _: u32, _: u32) -> PResult<UiTree> {
        self.log(format!("ui_tree {id}"));
        Ok(UiTree {
            root: node("", "Mock Window", "Window", r(10, 20, 300, 200)),
            node_count: 1,
            truncated: false,
        })
    }
    fn ui_find(&self, id: u64, q: &UiQuery, _limit: usize) -> PResult<(Vec<UiNode>, bool)> {
        self.log(format!("ui_find {id} {}", q.describe()));
        let all = vec![node("0", "OK", "Button", r(20, 30, 40, 20)), node("1", "Name", "Edit", r(20, 60, 100, 20))];
        let hits = all
            .into_iter()
            .filter(|n| q.name.as_ref().map(|w| n.name.to_lowercase().contains(&w.to_lowercase())).unwrap_or(true))
            .collect();
        Ok((hits, false))
    }
    fn ui_act(&self, id: u64, q: &UiQuery, a: &UiAction) -> PResult<UiActResult> {
        self.log(format!("ui_act {id} {} {a:?}", q.describe()));
        let (hits, _) = self.ui_find(id, q, 1)?;
        let element = hits.into_iter().next().ok_or("no element")?;
        Ok(UiActResult { element, method: "invoke".into(), value: None, toggle_state: None })
    }
    fn ui_element_at(&self, x: i32, y: i32) -> PResult<UiNode> {
        Ok(node("", &format!("at {x},{y}"), "Pane", r(x, y, 1, 1)))
    }
    fn ui_interactive(&self, _id: u64, _max: u32) -> PResult<Vec<UiNode>> {
        Ok(vec![node("0", "OK", "Button", r(2, 2, 12, 8))])
    }
    fn ocr(&self, image: &Image, _language: Option<&str>) -> PResult<OcrText> {
        self.log(format!("ocr {}x{}", image.width, image.height));
        let w = |t: &str, x| OcrWord { text: t.into(), bounds: r(x, 0, 1, 1) };
        Ok(OcrText {
            language: "en-US".into(),
            lines: vec![OcrLine { text: "Hello deskd".into(), bounds: r(0, 0, 3, 1), words: vec![w("Hello", 0), w("deskd", 2)] }],
        })
    }
    fn monitors(&self) -> PResult<Vec<MonitorInfo>> {
        Ok(vec![MonitorInfo {
            index: 0,
            name: "MOCK1".into(),
            primary: true,
            bounds: r(0, 0, 4, 2),
            work_area: r(0, 0, 4, 2),
            dpi: 96,
            scale: 1.0,
        }])
    }
    fn clipboard_get(&self) -> PResult<ClipboardState> {
        let t = self.clipboard.lock().unwrap().clone();
        Ok(ClipboardState { format_count: t.is_some() as u32, text: t, text_only: true })
    }
    fn clipboard_set(&self, text: &str) -> PResult<()> {
        self.log(format!("clipboard_set {} chars", text.chars().count()));
        *self.clipboard.lock().unwrap() = Some(text.to_string());
        Ok(())
    }
    fn list_processes(&self) -> PResult<Vec<ProcessInfo>> {
        Ok(vec![ProcessInfo { pid: 7, parent_pid: 1, name: "mock.exe".into(), threads: 3 }])
    }
}
