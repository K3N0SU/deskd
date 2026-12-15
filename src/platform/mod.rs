use serde::Serialize;

use crate::image::Image;
use crate::keys::Key;

#[cfg(windows)]
pub mod win;

#[cfg(not(windows))]
pub mod unsupported;

#[cfg(test)]
pub mod mock;

pub type PResult<T> = Result<T, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowInfo {
        pub id: u64,
    pub title: String,
    pub pid: u32,
    pub process: String,
        pub bounds: Rect,
    pub minimized: bool,
    pub maximized: bool,
    pub foreground: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
        Screen,
    Window(u64),
        Region(Rect),
}

#[derive(Debug, Clone)]
pub struct Captured {
    pub image: Image,
        pub origin_x: i32,
    pub origin_y: i32,
                pub method: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiNode {
            pub path: String,
    pub name: String,
    pub control_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub automation_id: String,
    pub bounds: Rect,
    pub enabled: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub offscreen: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<UiNode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiTree {
    pub root: UiNode,
    pub node_count: u32,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UiQuery {
    pub name: Option<String>,
    pub control_type: Option<String>,
    pub automation_id: Option<String>,
    pub path: Option<String>,
        pub exact: bool,
        pub max_nodes: u32,
}

impl UiQuery {
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(n) = &self.name {
            parts.push(format!("name {}{n:?}", if self.exact { "=" } else { "~" }));
        }
        if let Some(c) = &self.control_type {
            parts.push(format!("type {c}"));
        }
        if let Some(a) = &self.automation_id {
            parts.push(format!("automation id {a:?}"));
        }
        if let Some(p) = &self.path {
            parts.push(format!("path {p:?}"));
        }
        parts.join(", ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    Invoke,
    Toggle,
    SetValue(String),
    GetValue,
    Focus,
    Expand,
    Collapse,
    Select,
}

#[derive(Debug, Clone, Serialize)]
pub struct UiActResult {
    pub element: UiNode,
            pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle_state: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OcrWord {
    pub text: String,
    pub bounds: Rect,
}

#[derive(Debug, Clone, Serialize)]
pub struct OcrLine {
    pub text: String,
    pub bounds: Rect,
    pub words: Vec<OcrWord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OcrText {
    pub language: String,
    pub lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MonitorInfo {
    pub index: u32,
    pub name: String,
    pub primary: bool,
        pub bounds: Rect,
        pub work_area: Rect,
    pub dpi: u32,
        pub scale: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub threads: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClipboardState {
    pub text: Option<String>,
        pub format_count: u32,
            pub text_only: bool,
}

pub type Guard<'a> = &'a dyn Fn() -> Result<(), String>;

pub trait Platform: Send + Sync {
    fn name(&self) -> &'static str;
    fn capture(&self, target: CaptureTarget) -> PResult<Captured>;
    fn list_windows(&self) -> PResult<Vec<WindowInfo>>;
    fn foreground_window(&self) -> Option<u64>;
        fn focus_window(&self, id: u64) -> PResult<bool>;
    fn move_window(&self, id: u64, x: i32, y: i32) -> PResult<Rect>;
    fn resize_window(&self, id: u64, width: i32, height: i32) -> PResult<Rect>;
    fn minimize_window(&self, id: u64) -> PResult<()>;
    fn cursor_position(&self) -> PResult<(i32, i32)>;
    fn mouse_move(&self, x: i32, y: i32) -> PResult<()>;
    fn mouse_click(&self, at: Option<(i32, i32)>, button: MouseButton, count: u32) -> PResult<()>;
    fn mouse_drag(&self, from: (i32, i32), to: (i32, i32), button: MouseButton, guard: Guard) -> PResult<()>;
    fn mouse_scroll(&self, at: Option<(i32, i32)>, dx: i32, dy: i32) -> PResult<()>;
        fn type_text(&self, text: &str, guard: Guard) -> PResult<usize>;
    fn key_combo(&self, keys: &[Key]) -> PResult<()>;
    fn ui_tree(&self, id: u64, max_depth: u32, max_nodes: u32) -> PResult<UiTree>;
    fn ui_find(&self, id: u64, query: &UiQuery, limit: usize) -> PResult<(Vec<UiNode>, bool)>;
    fn ui_act(&self, id: u64, query: &UiQuery, action: &UiAction) -> PResult<UiActResult>;
    fn ui_element_at(&self, x: i32, y: i32) -> PResult<UiNode>;
        fn ui_interactive(&self, id: u64, max_nodes: u32) -> PResult<Vec<UiNode>>;
    fn monitors(&self) -> PResult<Vec<MonitorInfo>>;
        fn ocr(&self, image: &Image, language: Option<&str>) -> PResult<OcrText>;
    fn clipboard_get(&self) -> PResult<ClipboardState>;
    fn clipboard_set(&self, text: &str) -> PResult<()>;
    fn list_processes(&self) -> PResult<Vec<ProcessInfo>>;
}

pub fn native() -> std::sync::Arc<dyn Platform> {
    #[cfg(windows)]
    {
        std::sync::Arc::new(win::WindowsPlatform::new())
    }
    #[cfg(not(windows))]
    {
        std::sync::Arc::new(unsupported::Unsupported)
    }
}
