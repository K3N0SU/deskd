
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use std::sync::{Arc, Mutex};

use crate::control::Control;
use crate::events::EventHub;
use crate::image::{Image, downscale, encode_png, fit_size};
use crate::macros::MacroStep;
use crate::marks::{self, Mark};
use crate::keys::{Key, combo_label, parse_combo};
use crate::platform::{CaptureTarget, MouseButton, Platform, Rect, UiAction, UiQuery};
use crate::policy::Policy;

pub const TOOL_NAMES: &[&str] = &[
    "status",
    "cursor_position",
    "screenshot",
    "list_windows",
    "focus_window",
    "move_window",
    "resize_window",
    "minimize_window",
    "mouse_move",
    "mouse_click",
    "mouse_drag",
    "mouse_scroll",
    "type_text",
    "key_combo",
    "ui_tree",
    "ui_find",
    "ui_click",
    "ui_action",
    "ui_wait",
    "ui_element_at",
    "list_monitors",
    "screenshot_marks",
    "click_mark",
    "ocr",
    "macro_record_start",
    "macro_record_stop",
    "macro_list",
    "macro_run",
    "macro_delete",
    "events_subscribe",
    "events_unsubscribe",
    "events_poll",
    "launch_app",
    "clipboard_get",
    "clipboard_set",
    "list_processes",
    "run_shell",
];

const MAX_TEXT: usize = 10_000;
const DEFAULT_LONG_EDGE: u32 = 1568;


fn int(desc: &str) -> Value {
    json!({"type": "integer", "description": desc})
}

fn window_id() -> Value {
    int("Window id from list_windows.")
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false
    })
}

fn region_schema() -> Value {
    json!({
        "type": "object",
        "description": "A rectangle of the virtual desktop in physical pixels.",
        "properties": {"x": {"type": "integer"}, "y": {"type": "integer"}, "width": {"type": "integer", "minimum": 1}, "height": {"type": "integer", "minimum": 1}},
        "required": ["x", "y", "width", "height"],
        "additionalProperties": false
    })
}

fn ui_action_schema() -> Value {
    json!({"type": "string", "enum": ["invoke", "toggle", "set_value", "get_value", "focus", "expand", "collapse", "select"]})
}

fn selector_schema(extra: Value, needs_criterion: bool) -> Value {
    let mut props = json!({
        "window_id": window_id(),
        "name": {"type": "string", "description": "Element name (substring match, case-insensitive)."},
        "exact": {"type": "boolean", "default": false, "description": "Require the whole name to match."},
        "control_type": {"type": "string", "description": "E.g. Button, Edit, CheckBox, MenuItem, ListItem."},
        "automation_id": {"type": "string"},
        "path": {"type": "string", "description": "Tree path from ui_tree/ui_find, e.g. \"0.2.1\"."}
    });
    if let (Some(p), Some(e)) = (props.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            p.insert(k.clone(), v.clone());
        }
    }
    let mut required = vec!["window_id"];
    if extra.get("action").is_some() {
        required.push("action");
    }
    let mut schema = obj(props, &required);
    if needs_criterion {
        schema["anyOf"] = json!([
            {"required": ["name"]}, {"required": ["control_type"]},
            {"required": ["automation_id"]}, {"required": ["path"]}
        ]);
    }
    schema
}

struct Def {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    read_only: bool,
    destructive: bool,
    schema: Value,
}

fn defs() -> Vec<Def> {
    let button = json!({"type": "string", "enum": ["left", "right", "middle"], "default": "left"});
    let expect = int("Optional. Refuse to act unless this window id is the foreground window.");
    vec![
        Def {
            name: "status",
            title: "deskd status",
            description: "Report whether deskd is paused, the kill-switch hotkey, the policy decision for every tool, and file locations.",
            read_only: true,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
        Def {
            name: "cursor_position",
            title: "Cursor position",
            description: "Return the mouse cursor position in physical screen pixels.",
            read_only: true,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
        Def {
            name: "screenshot",
            title: "Screenshot",
            description: "Capture the whole desktop (all monitors) or one window as a PNG. By default the image is downscaled so its long edge is at most 1568 px; the reply says how image pixels map to screen coordinates.",
            read_only: true,
            destructive: false,
            schema: obj(
                json!({
                    "window_id": int("Capture only this window (works when it is covered by other windows, not when minimized)."),
                    "monitor": int("Capture only this monitor (index from list_monitors)."),
                    "region": region_schema(),
                    "max_width": int("Downscale so the width is at most this many pixels."),
                    "max_height": int("Downscale so the height is at most this many pixels."),
                    "full_resolution": {"type": "boolean", "description": "Skip the default downscale.", "default": false}
                }),
                &[],
            ),
        },
        Def {
            name: "list_windows",
            title: "List windows",
            description: "List visible top-level windows with id, title, process, bounds (physical pixels) and state.",
            read_only: true,
            destructive: false,
            schema: obj(
                json!({"title_contains": {"type": "string", "description": "Case-insensitive title filter."}}),
                &[],
            ),
        },
        Def {
            name: "focus_window",
            title: "Focus window",
            description: "Restore (if minimized) and bring a window to the foreground. Reports whether Windows actually granted focus.",
            read_only: false,
            destructive: false,
            schema: obj(json!({"window_id": window_id()}), &["window_id"]),
        },
        Def {
            name: "move_window",
            title: "Move window",
            description: "Move a window so its visible frame's top-left corner is at (x, y).",
            read_only: false,
            destructive: false,
            schema: obj(
                json!({"window_id": window_id(), "x": int("Screen x."), "y": int("Screen y.")}),
                &["window_id", "x", "y"],
            ),
        },
        Def {
            name: "resize_window",
            title: "Resize window",
            description: "Resize a window's visible frame, keeping its top-left corner.",
            read_only: false,
            destructive: false,
            schema: obj(
                json!({"window_id": window_id(), "width": int("Width, 50 to 20000."), "height": int("Height, 50 to 20000.")}),
                &["window_id", "width", "height"],
            ),
        },
        Def {
            name: "minimize_window",
            title: "Minimize window",
            description: "Minimize a window.",
            read_only: false,
            destructive: false,
            schema: obj(json!({"window_id": window_id()}), &["window_id"]),
        },
        Def {
            name: "mouse_move",
            title: "Move mouse",
            description: "Move the cursor to (x, y) in physical screen pixels.",
            read_only: false,
            destructive: false,
            schema: obj(json!({"x": int("Screen x."), "y": int("Screen y.")}), &["x", "y"]),
        },
        Def {
            name: "mouse_click",
            title: "Mouse click",
            description: "Click at (x, y), or at the current cursor position if x and y are omitted. count 2 is a double click.",
            read_only: false,
            destructive: true,
            schema: obj(
                json!({
                    "x": int("Screen x."), "y": int("Screen y."),
                    "button": button,
                    "count": {"type": "integer", "minimum": 1, "maximum": 3, "default": 1},
                    "expect_window_id": expect
                }),
                &[],
            ),
        },
        Def {
            name: "mouse_drag",
            title: "Mouse drag",
            description: "Press a button at (from_x, from_y), move in small steps to (to_x, to_y) and release.",
            read_only: false,
            destructive: true,
            schema: obj(
                json!({
                    "from_x": int("Start x."), "from_y": int("Start y."),
                    "to_x": int("End x."), "to_y": int("End y."),
                    "button": button
                }),
                &["from_x", "from_y", "to_x", "to_y"],
            ),
        },
        Def {
            name: "mouse_scroll",
            title: "Mouse scroll",
            description: "Scroll the wheel by dy notches (positive is up, away from the user) and dx notches horizontally (positive is right), optionally after moving to (x, y).",
            read_only: false,
            destructive: false,
            schema: obj(
                json!({
                    "x": int("Screen x."), "y": int("Screen y."),
                    "dy": {"type": "integer", "minimum": -50, "maximum": 50, "default": 0},
                    "dx": {"type": "integer", "minimum": -50, "maximum": 50, "default": 0}
                }),
                &[],
            ),
        },
        Def {
            name: "type_text",
            title: "Type text",
            description: "Type Unicode text into the foreground window as keyboard input. Newlines are sent as Enter. Pass expect_window_id so the text cannot land in the wrong window.",
            read_only: false,
            destructive: true,
            schema: obj(
                json!({"text": {"type": "string", "description": "At most 10000 characters."}, "expect_window_id": expect}),
                &["text"],
            ),
        },
        Def {
            name: "key_combo",
            title: "Key combo",
            description: "Press a key or combination such as \"enter\", \"ctrl+s\", \"alt+tab\", \"ctrl+shift+esc\". Modifiers: ctrl, shift, alt, win. Use \"plus\" for the + key.",
            read_only: false,
            destructive: true,
            schema: obj(json!({"keys": {"type": "string"}, "expect_window_id": expect}), &["keys"]),
        },
        Def {
            name: "ui_tree",
            title: "UI Automation tree",
            description: "Read a window's UI Automation control tree: name, control type, automation id, bounds and enabled state of each element.",
            read_only: true,
            destructive: false,
            schema: obj(
                json!({
                    "window_id": window_id(),
                    "max_depth": {"type": "integer", "minimum": 1, "maximum": 25, "default": 8},
                    "max_nodes": {"type": "integer", "minimum": 1, "maximum": 5000, "default": 400}
                }),
                &["window_id"],
            ),
        },
        Def {
            name: "ui_find",
            title: "Find UI elements",
            description: "Search a window's UI Automation tree for elements matching name (substring unless exact), control_type, automation_id and/or path. Returns matching elements with their paths and bounds.",
            read_only: true,
            destructive: false,
            schema: selector_schema(json!({"limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 20}}), false),
        },
        Def {
            name: "ui_click",
            title: "Click UI element",
            description: "Activate the first matching element through UI Automation's Invoke pattern, falling back to a mouse click at its centre. Same selector as ui_find; at least one criterion is required.",
            read_only: false,
            destructive: true,
            schema: selector_schema(json!({}), true),
        },
        Def {
            name: "ui_action",
            title: "UI element action",
            description: "Perform a UI Automation pattern action on the first matching element: invoke, toggle (checkboxes), set_value (edits; replaces the text without keystrokes), get_value, focus, expand, collapse, select.",
            read_only: false,
            destructive: true,
            schema: selector_schema(
                json!({
                    "action": {"type": "string", "enum": ["invoke", "toggle", "set_value", "get_value", "focus", "expand", "collapse", "select"]},
                    "value": {"type": "string", "description": "Text for set_value."}
                }),
                true,
            ),
        },
        Def {
            name: "ui_wait",
            title: "Wait for UI element",
            description: "Poll a window until an element matching the selector appears (or disappears with gone=true), up to timeout_ms (max 60000). Returns the element and how long it took.",
            read_only: true,
            destructive: false,
            schema: selector_schema(
                json!({
                    "gone": {"type": "boolean", "default": false},
                    "timeout_ms": {"type": "integer", "minimum": 100, "maximum": 60000, "default": 10000}
                }),
                true,
            ),
        },
        Def {
            name: "ui_element_at",
            title: "Element at point",
            description: "Return the UI Automation element under a screen point (name, control type, bounds).",
            read_only: true,
            destructive: false,
            schema: obj(json!({"x": int("Screen x."), "y": int("Screen y.")}), &["x", "y"]),
        },
        Def {
            name: "list_monitors",
            title: "List monitors",
            description: "List monitors with bounds and work area in physical virtual-desktop pixels, DPI and scale factor. Negative coordinates are normal for monitors left of or above the primary.",
            read_only: true,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
        Def {
            name: "screenshot_marks",
            title: "Screenshot with numbered marks",
            description: "Capture a window with a numbered box drawn over each visible interactive element (buttons, fields, links, menu items...). Returns the image and the list of marks; use click_mark with a number to act on an element. Marks are replaced by the next screenshot_marks call.",
            read_only: true,
            destructive: false,
            schema: obj(
                json!({
                    "window_id": window_id(),
                    "max_marks": {"type": "integer", "minimum": 1, "maximum": 300, "default": 120},
                    "max_width": int("Downscale so the width is at most this many pixels."),
                    "max_height": int("Downscale so the height is at most this many pixels.")
                }),
                &["window_id"],
            ),
        },
        Def {
            name: "click_mark",
            title: "Act on a mark",
            description: "Act on an element numbered by the last screenshot_marks call. The default action is invoke (click); other UI Automation actions are available as in ui_action. Fails if the window's UI changed so the element is no longer at the same place in the tree.",
            read_only: false,
            destructive: true,
            schema: obj(
                json!({
                    "mark": {"type": "integer", "minimum": 1},
                    "action": ui_action_schema(),
                    "value": {"type": "string", "description": "Text for set_value."}
                }),
                &["mark"],
            ),
        },
        Def {
            name: "ocr",
            title: "Read text on screen (OCR)",
            description: "Recognize text in a window, a monitor, a screen region, or the whole desktop with the Windows OCR engine (runs locally). Returns lines and words with screen coordinates. With find, returns only matching lines and their centre points, e.g. to click a label that has no UI Automation element.",
            read_only: true,
            destructive: false,
            schema: obj(
                json!({
                    "window_id": int("Read this window."),
                    "monitor": int("Read this monitor (index from list_monitors)."),
                    "region": region_schema(),
                    "language": {"type": "string", "description": "BCP-47 tag such as en-US; needs that OCR language pack. Default: the user's profile languages."},
                    "find": {"type": "string", "description": "Only return lines containing this text (case-insensitive)."}
                }),
                &[],
            ),
        },
        Def {
            name: "macro_record_start",
            title: "Start recording a macro",
            description: "Start recording the following successful tool calls (except status, macro and event tools) into a named macro. Stop with macro_record_stop.",
            read_only: false,
            destructive: false,
            schema: obj(json!({"name": {"type": "string", "pattern": "^[A-Za-z0-9_-]{1,64}$"}}), &["name"]),
        },
        Def {
            name: "macro_record_stop",
            title: "Stop recording",
            description: "Stop recording and save the macro to the config folder (or drop it with discard=true).",
            read_only: false,
            destructive: false,
            schema: obj(json!({"discard": {"type": "boolean", "default": false}}), &[]),
        },
        Def {
            name: "macro_list",
            title: "List macros",
            description: "List saved macros with their step counts.",
            read_only: true,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
        Def {
            name: "macro_run",
            title: "Run a macro",
            description: "Replay a saved macro. Each step still passes the pause check, rate limit, policy deny rules, foreground checks and audit log; one confirmation for the whole macro (listing every step) replaces per-step dialogs. Stops at the first failed step unless continue_on_error is true.",
            read_only: false,
            destructive: true,
            schema: obj(
                json!({
                    "name": {"type": "string"},
                    "continue_on_error": {"type": "boolean", "default": false},
                    "speed": {"type": "number", "minimum": 0.1, "maximum": 10, "default": 1, "description": "Recorded delays are divided by this."}
                }),
                &["name"],
            ),
        },
        Def {
            name: "macro_delete",
            title: "Delete a macro",
            description: "Delete a saved macro file.",
            read_only: false,
            destructive: true,
            schema: obj(json!({"name": {"type": "string"}}), &["name"]),
        },
        Def {
            name: "events_subscribe",
            title: "Subscribe to desktop events",
            description: "Start watching for desktop events: window_opened, window_closed, focus_changed, title_changed. The window list is polled every 250 ms. Over stdio, events are also pushed as notifications/deskd/event; on any transport, collect them with events_poll.",
            read_only: true,
            destructive: false,
            schema: obj(
                json!({"kinds": {"type": "array", "items": {"type": "string", "enum": crate::events::KINDS}, "minItems": 1}}),
                &["kinds"],
            ),
        },
        Def {
            name: "events_unsubscribe",
            title: "Unsubscribe",
            description: "Stop watching the given event kinds (all of them when kinds is omitted).",
            read_only: true,
            destructive: false,
            schema: obj(json!({"kinds": {"type": "array", "items": {"type": "string", "enum": crate::events::KINDS}}}), &[]),
        },
        Def {
            name: "events_poll",
            title: "Poll events",
            description: "Return queued desktop events (oldest first), waiting up to wait_ms for the first one.",
            read_only: true,
            destructive: false,
            schema: obj(
                json!({
                    "max": {"type": "integer", "minimum": 1, "maximum": 500, "default": 100},
                    "wait_ms": {"type": "integer", "minimum": 0, "maximum": 30000, "default": 0}
                }),
                &[],
            ),
        },
        Def {
            name: "launch_app",
            title: "Launch application",
            description: "Start a program from the allow list in policy.toml. Returns its process id.",
            read_only: false,
            destructive: false,
            schema: obj(
                json!({
                    "app": {"type": "string", "description": "Allow-list entry, its file name or its name without extension."},
                    "args": {"type": "array", "items": {"type": "string"}, "maxItems": 32}
                }),
                &["app"],
            ),
        },
        Def {
            name: "clipboard_get",
            title: "Read clipboard",
            description: "Return the clipboard's text, if any, and whether it holds non-text formats.",
            read_only: true,
            destructive: false,
            schema: obj(json!({}), &[]),
        },
        Def {
            name: "clipboard_set",
            title: "Write clipboard",
            description: "Replace the clipboard contents with text.",
            read_only: false,
            destructive: true,
            schema: obj(
                json!({"text": {"type": "string", "description": "At most 10000 characters."}}),
                &["text"],
            ),
        },
        Def {
            name: "list_processes",
            title: "List processes",
            description: "List running processes (pid, parent pid, executable name, thread count).",
            read_only: true,
            destructive: false,
            schema: obj(json!({"name_contains": {"type": "string"}}), &[]),
        },
        Def {
            name: "run_shell",
            title: "Run shell command",
            description: "Run a command with cmd.exe /C (sh -c elsewhere) and return exit code, stdout and stderr. Disabled unless enabled in policy.toml.",
            read_only: false,
            destructive: true,
            schema: obj(
                json!({"command": {"type": "string"}, "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 3600}}),
                &["command"],
            ),
        },
    ]
}

pub fn tool_list() -> Vec<Value> {
    defs()
        .into_iter()
        .map(|d| {
            json!({
                "name": d.name,
                "title": d.title,
                "description": d.description,
                "inputSchema": d.schema,
                "annotations": {
                    "title": d.title,
                    "readOnlyHint": d.read_only,
                    "destructiveHint": d.destructive,
                    "openWorldHint": false
                }
            })
        })
        .collect()
}


#[derive(Debug, Clone)]
pub enum ToolCall {
    Status,
    CursorPosition,
    Screenshot { target: CaptureSpec, max_width: Option<u32>, max_height: Option<u32> },
    ScreenshotMarks { window_id: u64, max_marks: usize, max_width: Option<u32>, max_height: Option<u32> },
    ClickMark { mark: u32, action: UiAction, resolved: Option<Mark> },
    Ocr { target: CaptureSpec, language: Option<String>, find: Option<String> },
    MacroRecordStart { name: String },
    MacroRecordStop { discard: bool },
    MacroList,
    MacroRun { name: String, continue_on_error: bool, speed: f64, steps: Option<Vec<MacroStep>> },
    MacroDelete { name: String },
    EventsSubscribe { kinds: Vec<String> },
    EventsUnsubscribe { kinds: Vec<String> },
    EventsPoll { max: usize, wait_ms: u64 },
    ListWindows { title_contains: Option<String> },
    FocusWindow { window_id: u64 },
    MoveWindow { window_id: u64, x: i32, y: i32 },
    ResizeWindow { window_id: u64, width: i32, height: i32 },
    MinimizeWindow { window_id: u64 },
    MouseMove { x: i32, y: i32 },
    MouseClick { at: Option<(i32, i32)>, button: MouseButton, count: u32, expect_window_id: Option<u64> },
    MouseDrag { from: (i32, i32), to: (i32, i32), button: MouseButton },
    MouseScroll { at: Option<(i32, i32)>, dx: i32, dy: i32 },
    TypeText { text: String, expect_window_id: Option<u64> },
    KeyCombo { keys: Vec<Key>, expect_window_id: Option<u64> },
    UiTree { window_id: u64, max_depth: u32, max_nodes: u32 },
    UiFind { window_id: u64, query: UiQuery, limit: usize },
    UiClick { window_id: u64, query: UiQuery },
    UiAction { window_id: u64, query: UiQuery, action: UiAction },
    UiWait { window_id: u64, query: UiQuery, gone: bool, timeout_ms: u64 },
    UiElementAt { x: i32, y: i32 },
    ListMonitors,
    LaunchApp { app: String, args: Vec<String> },
    ClipboardGet,
    ClipboardSet { text: String },
    ListProcesses { name_contains: Option<String> },
    RunShell { command: String, timeout_secs: Option<u64> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CaptureSpec {
    Screen,
    Window(u64),
    Monitor(u32),
    Region(Rect),
}

impl CaptureSpec {
    fn describe(&self, w: &dyn Fn(&u64) -> String) -> String {
        match self {
            CaptureSpec::Screen => "the whole desktop".into(),
            CaptureSpec::Window(id) => w(id),
            CaptureSpec::Monitor(i) => format!("monitor {i}"),
            CaptureSpec::Region(r) => format!("the region {}x{} at ({}, {})", r.width, r.height, r.x, r.y),
        }
    }

    fn resolve(&self, p: &dyn Platform) -> Result<CaptureTarget, String> {
        Ok(match self {
            CaptureSpec::Screen => CaptureTarget::Screen,
            CaptureSpec::Window(id) => CaptureTarget::Window(*id),
            CaptureSpec::Region(r) => CaptureTarget::Region(*r),
            CaptureSpec::Monitor(i) => {
                let mons = p.monitors()?;
                let m = mons
                    .iter()
                    .find(|m| m.index == *i)
                    .ok_or_else(|| format!("no monitor {i}; there are {}", mons.len()))?;
                CaptureTarget::Region(m.bounds)
            }
        })
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct RegionArgs {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn capture_spec(window_id: Option<u64>, monitor: Option<u32>, region: Option<RegionArgs>) -> Result<CaptureSpec, String> {
    let n = window_id.is_some() as u8 + monitor.is_some() as u8 + region.is_some() as u8;
    if n > 1 {
        return Err("invalid arguments: give at most one of window_id, monitor, region".into());
    }
    Ok(if let Some(id) = window_id {
        CaptureSpec::Window(nonzero(id)?)
    } else if let Some(m) = monitor {
        CaptureSpec::Monitor(m)
    } else if let Some(r) = region {
        if r.width < 1 || r.height < 1 || r.width > 32_000 || r.height > 32_000 {
            return Err("invalid arguments: region width/height must be 1..=32000".into());
        }
        CaptureSpec::Region(Rect { x: r.x, y: r.y, width: r.width, height: r.height })
    } else {
        CaptureSpec::Screen
    })
}

fn ui_action_from(action: Option<&str>, value: Option<String>, default: Option<UiAction>) -> Result<UiAction, String> {
    Ok(match (action, value) {
        (Some("set_value"), Some(v)) => {
            check_text(&v)?;
            UiAction::SetValue(v)
        }
        (Some("set_value"), None) => return Err("invalid arguments: set_value needs value".into()),
        (_, Some(_)) => return Err("invalid arguments: value is only used with set_value".into()),
        (Some("invoke"), None) => UiAction::Invoke,
        (Some("toggle"), None) => UiAction::Toggle,
        (Some("get_value"), None) => UiAction::GetValue,
        (Some("focus"), None) => UiAction::Focus,
        (Some("expand"), None) => UiAction::Expand,
        (Some("collapse"), None) => UiAction::Collapse,
        (Some("select"), None) => UiAction::Select,
        (Some(other), None) => return Err(format!("invalid arguments: unknown action {other:?}")),
        (None, None) => default.ok_or("invalid arguments: missing field `action`")?,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarksArgs {
    window_id: u64,
    max_marks: Option<usize>,
    max_width: Option<u32>,
    max_height: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClickMarkArgs {
    mark: u32,
    action: Option<String>,
    value: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OcrArgs {
    window_id: Option<u64>,
    monitor: Option<u32>,
    region: Option<RegionArgs>,
    language: Option<String>,
    find: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopArgs {
    #[serde(default)]
    discard: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MacroRunArgs {
    name: String,
    #[serde(default)]
    continue_on_error: bool,
    speed: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KindsArgs {
    kinds: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PollArgs {
    max: Option<usize>,
    wait_ms: Option<u64>,
}

fn kinds(k: Option<Vec<String>>, required: bool) -> Result<Vec<String>, String> {
    let k = k.unwrap_or_default();
    if required && k.is_empty() {
        return Err("invalid arguments: kinds must list at least one event kind".into());
    }
    if let Some(bad) = k.iter().find(|x| !crate::events::KINDS.contains(&x.as_str())) {
        return Err(format!("invalid arguments: unknown event kind {bad:?} (expected one of {:?})", crate::events::KINDS));
    }
    Ok(k)
}

fn de<T: DeserializeOwned>(args: &Value) -> Result<T, String> {
    let v = if args.is_null() { json!({}) } else { args.clone() };
    serde_json::from_value(v).map_err(|e| format!("invalid arguments: {e}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenshotArgs {
    window_id: Option<u64>,
    monitor: Option<u32>,
    region: Option<RegionArgs>,
    max_width: Option<u32>,
    max_height: Option<u32>,
    #[serde(default)]
    full_resolution: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TitleFilter {
    title_contains: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WinArgs {
    window_id: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveArgs {
    window_id: u64,
    x: i32,
    y: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResizeArgs {
    window_id: u64,
    width: i32,
    height: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PointArgs {
    x: i32,
    y: i32,
}

fn left() -> MouseButton {
    MouseButton::Left
}
fn one() -> u32 {
    1
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClickArgs {
    x: Option<i32>,
    y: Option<i32>,
    #[serde(default = "left")]
    button: MouseButton,
    #[serde(default = "one")]
    count: u32,
    expect_window_id: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DragArgs {
    from_x: i32,
    from_y: i32,
    to_x: i32,
    to_y: i32,
    #[serde(default = "left")]
    button: MouseButton,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScrollArgs {
    x: Option<i32>,
    y: Option<i32>,
    #[serde(default)]
    dx: i32,
    #[serde(default)]
    dy: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeArgs {
    text: String,
    expect_window_id: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyArgs {
    keys: String,
    expect_window_id: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UiTreeArgs {
    window_id: u64,
    max_depth: Option<u32>,
    max_nodes: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectorArgs {
    window_id: u64,
    name: Option<String>,
    #[serde(default)]
    exact: bool,
    control_type: Option<String>,
    automation_id: Option<String>,
    path: Option<String>,
    limit: Option<usize>,
    action: Option<String>,
    value: Option<String>,
    #[serde(default)]
    gone: bool,
    timeout_ms: Option<u64>,
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.trim().is_empty())
}

impl SelectorArgs {
    fn query(&self, need_criterion: bool) -> Result<UiQuery, String> {
        let q = UiQuery {
            name: non_empty(self.name.clone()),
            control_type: non_empty(self.control_type.clone()),
            automation_id: non_empty(self.automation_id.clone()),
            path: self.path.clone(),
            exact: self.exact,
            max_nodes: 5000,
        };
        if let Some(p) = &q.path {
            if !p.is_empty() && !p.split('.').all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit())) {
                return Err(format!("invalid arguments: path {p:?} must look like \"0.3.1\""));
            }
        }
        if need_criterion && q.name.is_none() && q.control_type.is_none() && q.automation_id.is_none() && q.path.is_none() {
            return Err("invalid arguments: give at least one of name, control_type, automation_id, path".into());
        }
        Ok(q)
    }

    fn only(&self, allowed: &[&str]) -> Result<(), String> {
        let present = [
            ("limit", self.limit.is_some()),
            ("action", self.action.is_some()),
            ("value", self.value.is_some()),
            ("gone", self.gone),
            ("timeout_ms", self.timeout_ms.is_some()),
        ];
        for (k, set) in present {
            if set && !allowed.contains(&k) {
                return Err(format!("invalid arguments: unknown field `{k}` for this tool"));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LaunchArgs {
    app: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextArgs {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcArgs {
    name_contains: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellArgs {
    command: String,
    timeout_secs: Option<u64>,
}

fn opt_point(x: Option<i32>, y: Option<i32>) -> Result<Option<(i32, i32)>, String> {
    match (x, y) {
        (Some(x), Some(y)) => Ok(Some((x, y))),
        (None, None) => Ok(None),
        _ => Err("invalid arguments: give both x and y or neither".into()),
    }
}

fn nonzero(id: u64) -> Result<u64, String> {
    if id == 0 {
        Err("invalid arguments: window_id must not be 0".into())
    } else {
        Ok(id)
    }
}

fn check_text(t: &str) -> Result<(), String> {
    if t.chars().count() > MAX_TEXT {
        Err(format!("invalid arguments: text longer than {MAX_TEXT} characters"))
    } else {
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    UnknownTool(String),
    InvalidArgs(String),
}

pub fn parse(name: &str, args: &Value) -> Result<ToolCall, ParseError> {
    if !TOOL_NAMES.contains(&name) {
        return Err(ParseError::UnknownTool(name.to_string()));
    }
    if !(args.is_object() || args.is_null()) {
        return Err(ParseError::InvalidArgs("invalid arguments: must be an object".into()));
    }
    parse_inner(name, args).map_err(ParseError::InvalidArgs)
}

fn parse_inner(name: &str, a: &Value) -> Result<ToolCall, String> {
    Ok(match name {
        "status" => {
            de::<NoArgs>(a)?;
            ToolCall::Status
        }
        "cursor_position" => {
            de::<NoArgs>(a)?;
            ToolCall::CursorPosition
        }
        "screenshot" => {
            let s: ScreenshotArgs = de(a)?;
            if s.max_width == Some(0) || s.max_height == Some(0) {
                return Err("invalid arguments: max_width/max_height must be positive".into());
            }
            if s.full_resolution && (s.max_width.is_some() || s.max_height.is_some()) {
                return Err("invalid arguments: full_resolution conflicts with max_width/max_height".into());
            }
            let target = capture_spec(s.window_id, s.monitor, s.region)?;
            let (mw, mh) = if s.full_resolution {
                (None, None)
            } else if s.max_width.is_none() && s.max_height.is_none() {
                (Some(DEFAULT_LONG_EDGE), Some(DEFAULT_LONG_EDGE))
            } else {
                (s.max_width, s.max_height)
            };
            ToolCall::Screenshot { target, max_width: mw, max_height: mh }
        }
        "screenshot_marks" => {
            let m: MarksArgs = de(a)?;
            if m.max_width == Some(0) || m.max_height == Some(0) {
                return Err("invalid arguments: max_width/max_height must be positive".into());
            }
            let max_marks = m.max_marks.unwrap_or(120);
            if !(1..=300).contains(&max_marks) {
                return Err("invalid arguments: max_marks must be 1..=300".into());
            }
            let (mw, mh) = if m.max_width.is_none() && m.max_height.is_none() {
                (Some(DEFAULT_LONG_EDGE), Some(DEFAULT_LONG_EDGE))
            } else {
                (m.max_width, m.max_height)
            };
            ToolCall::ScreenshotMarks { window_id: nonzero(m.window_id)?, max_marks, max_width: mw, max_height: mh }
        }
        "click_mark" => {
            let c: ClickMarkArgs = de(a)?;
            if c.mark == 0 {
                return Err("invalid arguments: mark numbers start at 1".into());
            }
            let action = ui_action_from(c.action.as_deref(), c.value, Some(UiAction::Invoke))?;
            ToolCall::ClickMark { mark: c.mark, action, resolved: None }
        }
        "ocr" => {
            let o: OcrArgs = de(a)?;
            let target = capture_spec(o.window_id, o.monitor, o.region)?;
            if let Some(l) = &o.language {
                if l.is_empty() || l.len() > 35 || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err("invalid arguments: language must be a BCP-47 tag like en-US".into());
                }
            }
            let find = o.find.filter(|f| !f.trim().is_empty());
            if find.as_ref().is_some_and(|f| f.chars().count() > 200) {
                return Err("invalid arguments: find is limited to 200 characters".into());
            }
            ToolCall::Ocr { target, language: o.language, find }
        }
        "macro_record_start" => {
            let n: NameArgs = de(a)?;
            crate::macros::valid_name(&n.name).map_err(|e| format!("invalid arguments: {e}"))?;
            ToolCall::MacroRecordStart { name: n.name }
        }
        "macro_record_stop" => ToolCall::MacroRecordStop { discard: de::<StopArgs>(a)?.discard },
        "macro_list" => {
            de::<NoArgs>(a)?;
            ToolCall::MacroList
        }
        "macro_run" => {
            let r: MacroRunArgs = de(a)?;
            crate::macros::valid_name(&r.name).map_err(|e| format!("invalid arguments: {e}"))?;
            let speed = r.speed.unwrap_or(1.0);
            if !(0.1..=10.0).contains(&speed) {
                return Err("invalid arguments: speed must be between 0.1 and 10".into());
            }
            ToolCall::MacroRun { name: r.name, continue_on_error: r.continue_on_error, speed, steps: None }
        }
        "macro_delete" => {
            let n: NameArgs = de(a)?;
            crate::macros::valid_name(&n.name).map_err(|e| format!("invalid arguments: {e}"))?;
            ToolCall::MacroDelete { name: n.name }
        }
        "events_subscribe" => ToolCall::EventsSubscribe { kinds: kinds(de::<KindsArgs>(a)?.kinds, true)? },
        "events_unsubscribe" => ToolCall::EventsUnsubscribe { kinds: kinds(de::<KindsArgs>(a)?.kinds, false)? },
        "events_poll" => {
            let p: PollArgs = de(a)?;
            let max = p.max.unwrap_or(100);
            let wait_ms = p.wait_ms.unwrap_or(0);
            if !(1..=500).contains(&max) || wait_ms > 30_000 {
                return Err("invalid arguments: max must be 1..=500 and wait_ms at most 30000".into());
            }
            ToolCall::EventsPoll { max, wait_ms }
        }

        "list_windows" => ToolCall::ListWindows { title_contains: de::<TitleFilter>(a)?.title_contains },
        "focus_window" => ToolCall::FocusWindow { window_id: nonzero(de::<WinArgs>(a)?.window_id)? },
        "minimize_window" => ToolCall::MinimizeWindow { window_id: nonzero(de::<WinArgs>(a)?.window_id)? },
        "move_window" => {
            let m: MoveArgs = de(a)?;
            ToolCall::MoveWindow { window_id: nonzero(m.window_id)?, x: m.x, y: m.y }
        }
        "resize_window" => {
            let r: ResizeArgs = de(a)?;
            if !(50..=20_000).contains(&r.width) || !(50..=20_000).contains(&r.height) {
                return Err("invalid arguments: width and height must be between 50 and 20000".into());
            }
            ToolCall::ResizeWindow { window_id: nonzero(r.window_id)?, width: r.width, height: r.height }
        }
        "mouse_move" => {
            let p: PointArgs = de(a)?;
            ToolCall::MouseMove { x: p.x, y: p.y }
        }
        "mouse_click" => {
            let c: ClickArgs = de(a)?;
            if !(1..=3).contains(&c.count) {
                return Err("invalid arguments: count must be 1, 2 or 3".into());
            }
            ToolCall::MouseClick {
                at: opt_point(c.x, c.y)?,
                button: c.button,
                count: c.count,
                expect_window_id: c.expect_window_id,
            }
        }
        "mouse_drag" => {
            let d: DragArgs = de(a)?;
            ToolCall::MouseDrag { from: (d.from_x, d.from_y), to: (d.to_x, d.to_y), button: d.button }
        }
        "mouse_scroll" => {
            let s: ScrollArgs = de(a)?;
            if s.dx.abs() > 50 || s.dy.abs() > 50 {
                return Err("invalid arguments: dx and dy must be within -50..=50".into());
            }
            if s.dx == 0 && s.dy == 0 {
                return Err("invalid arguments: dx and dy are both 0".into());
            }
            ToolCall::MouseScroll { at: opt_point(s.x, s.y)?, dx: s.dx, dy: s.dy }
        }
        "type_text" => {
            let t: TypeArgs = de(a)?;
            check_text(&t.text)?;
            if t.text.is_empty() {
                return Err("invalid arguments: text is empty".into());
            }
            ToolCall::TypeText { text: t.text, expect_window_id: t.expect_window_id }
        }
        "key_combo" => {
            let k: KeyArgs = de(a)?;
            let keys = parse_combo(&k.keys).map_err(|e| format!("invalid arguments: {e}"))?;
            ToolCall::KeyCombo { keys, expect_window_id: k.expect_window_id }
        }
        "ui_tree" => {
            let u: UiTreeArgs = de(a)?;
            let max_depth = u.max_depth.unwrap_or(8);
            let max_nodes = u.max_nodes.unwrap_or(400);
            if !(1..=25).contains(&max_depth) || !(1..=5000).contains(&max_nodes) {
                return Err("invalid arguments: max_depth 1..=25, max_nodes 1..=5000".into());
            }
            ToolCall::UiTree { window_id: nonzero(u.window_id)?, max_depth, max_nodes }
        }
        "ui_find" => {
            let a2: SelectorArgs = de(a)?;
            a2.only(&["limit"])?;
            let limit = a2.limit.unwrap_or(20);
            if !(1..=200).contains(&limit) {
                return Err("invalid arguments: limit must be 1..=200".into());
            }
            ToolCall::UiFind { window_id: nonzero(a2.window_id)?, query: a2.query(false)?, limit }
        }
        "ui_click" => {
            let a2: SelectorArgs = de(a)?;
            a2.only(&[])?;
            ToolCall::UiClick { window_id: nonzero(a2.window_id)?, query: a2.query(true)? }
        }
        "ui_action" => {
            let a2: SelectorArgs = de(a)?;
            a2.only(&["action", "value"])?;
            let action = ui_action_from(a2.action.as_deref(), a2.value.clone(), None)?;
            ToolCall::UiAction { window_id: nonzero(a2.window_id)?, query: a2.query(true)?, action }
        }
        "ui_wait" => {
            let a2: SelectorArgs = de(a)?;
            a2.only(&["gone", "timeout_ms"])?;
            let timeout_ms = a2.timeout_ms.unwrap_or(10_000);
            if !(100..=60_000).contains(&timeout_ms) {
                return Err("invalid arguments: timeout_ms must be 100..=60000".into());
            }
            ToolCall::UiWait { window_id: nonzero(a2.window_id)?, query: a2.query(true)?, gone: a2.gone, timeout_ms }
        }
        "ui_element_at" => {
            let p: PointArgs = de(a)?;
            ToolCall::UiElementAt { x: p.x, y: p.y }
        }
        "list_monitors" => {
            de::<NoArgs>(a)?;
            ToolCall::ListMonitors
        }
        "launch_app" => {
            let l: LaunchArgs = de(a)?;
            if l.args.len() > 32 || l.args.iter().any(|s| s.len() > 1024 || s.contains('\0')) {
                return Err("invalid arguments: at most 32 args of at most 1024 bytes each".into());
            }
            ToolCall::LaunchApp { app: l.app, args: l.args }
        }
        "clipboard_get" => {
            de::<NoArgs>(a)?;
            ToolCall::ClipboardGet
        }
        "clipboard_set" => {
            let t: TextArgs = de(a)?;
            check_text(&t.text)?;
            ToolCall::ClipboardSet { text: t.text }
        }
        "list_processes" => ToolCall::ListProcesses { name_contains: de::<ProcArgs>(a)?.name_contains },
        "run_shell" => {
            let s: ShellArgs = de(a)?;
            if s.command.trim().is_empty() || s.command.len() > 8192 {
                return Err("invalid arguments: command must be 1..=8192 bytes".into());
            }
            if let Some(t) = s.timeout_secs {
                if !(1..=3600).contains(&t) {
                    return Err("invalid arguments: timeout_secs must be 1..=3600".into());
                }
            }
            ToolCall::RunShell { command: s.command, timeout_secs: s.timeout_secs }
        }
        _ => unreachable!("checked against TOOL_NAMES"),
    })
}

fn action_verb(action: &UiAction) -> String {
    match action {
        UiAction::Invoke => "Activate (click)".to_string(),
        UiAction::Toggle => "Toggle".to_string(),
        UiAction::SetValue(v) => format!("Set the text to {} in", quote(v, 300)),
        UiAction::GetValue => "Read the value of".to_string(),
        UiAction::Focus => "Focus".to_string(),
        UiAction::Expand => "Expand".to_string(),
        UiAction::Collapse => "Collapse".to_string(),
        UiAction::Select => "Select".to_string(),
    }
}

fn truncate_str(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { format!("{}...", s.chars().take(max).collect::<String>()) }
}

fn quote(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        format!("{s:?}")
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head:?}... ({n} characters)")
    }
}

fn button_name(b: MouseButton) -> &'static str {
    match b {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    }
}

impl ToolCall {
    pub fn name(&self) -> &'static str {
        match self {
            ToolCall::Status => "status",
            ToolCall::CursorPosition => "cursor_position",
            ToolCall::Screenshot { .. } => "screenshot",
            ToolCall::ListWindows { .. } => "list_windows",
            ToolCall::FocusWindow { .. } => "focus_window",
            ToolCall::MoveWindow { .. } => "move_window",
            ToolCall::ResizeWindow { .. } => "resize_window",
            ToolCall::MinimizeWindow { .. } => "minimize_window",
            ToolCall::MouseMove { .. } => "mouse_move",
            ToolCall::MouseClick { .. } => "mouse_click",
            ToolCall::MouseDrag { .. } => "mouse_drag",
            ToolCall::MouseScroll { .. } => "mouse_scroll",
            ToolCall::TypeText { .. } => "type_text",
            ToolCall::KeyCombo { .. } => "key_combo",
            ToolCall::UiTree { .. } => "ui_tree",
            ToolCall::UiFind { .. } => "ui_find",
            ToolCall::UiClick { .. } => "ui_click",
            ToolCall::UiAction { .. } => "ui_action",
            ToolCall::UiWait { .. } => "ui_wait",
            ToolCall::UiElementAt { .. } => "ui_element_at",
            ToolCall::ListMonitors => "list_monitors",
            ToolCall::ScreenshotMarks { .. } => "screenshot_marks",
            ToolCall::ClickMark { .. } => "click_mark",
            ToolCall::Ocr { .. } => "ocr",
            ToolCall::MacroRecordStart { .. } => "macro_record_start",
            ToolCall::MacroRecordStop { .. } => "macro_record_stop",
            ToolCall::MacroList => "macro_list",
            ToolCall::MacroRun { .. } => "macro_run",
            ToolCall::MacroDelete { .. } => "macro_delete",
            ToolCall::EventsSubscribe { .. } => "events_subscribe",
            ToolCall::EventsUnsubscribe { .. } => "events_unsubscribe",
            ToolCall::EventsPoll { .. } => "events_poll",
            ToolCall::LaunchApp { .. } => "launch_app",
            ToolCall::ClipboardGet => "clipboard_get",
            ToolCall::ClipboardSet { .. } => "clipboard_set",
            ToolCall::ListProcesses { .. } => "list_processes",
            ToolCall::RunShell { .. } => "run_shell",
        }
    }

    pub fn describe(&self, window_title: &dyn Fn(u64) -> String) -> String {
        let w = |id: &u64| format!("window {id} ({})", window_title(*id));
        let target = |e: &Option<u64>| match e {
            Some(id) => w(id),
            None => "the foreground window".to_string(),
        };
        match self {
            ToolCall::Status => "Report deskd status.".into(),
            ToolCall::CursorPosition => "Read the cursor position.".into(),
            ToolCall::Screenshot { target, .. } => format!("Take a screenshot of {}.", target.describe(&w)),
            ToolCall::ListWindows { .. } => "List open windows.".into(),
            ToolCall::FocusWindow { window_id } => format!("Bring {} to the foreground.", w(window_id)),
            ToolCall::MoveWindow { window_id, x, y } => format!("Move {} to ({x}, {y}).", w(window_id)),
            ToolCall::ResizeWindow { window_id, width, height } => {
                format!("Resize {} to {width} x {height}.", w(window_id))
            }
            ToolCall::MinimizeWindow { window_id } => format!("Minimize {}.", w(window_id)),
            ToolCall::MouseMove { x, y } => format!("Move the mouse to ({x}, {y})."),
            ToolCall::MouseClick { at, button, count, expect_window_id } => {
                let kind = match count {
                    1 => "Click",
                    2 => "Double-click",
                    _ => "Triple-click",
                };
                let place = match at {
                    Some((x, y)) => format!("at ({x}, {y})"),
                    None => "at the current cursor position".into(),
                };
                let guard = expect_window_id
                    .map(|id| format!(" (only if {} is in front)", w(&id)))
                    .unwrap_or_default();
                format!("{kind} the {} mouse button {place}{guard}.", button_name(*button))
            }
            ToolCall::MouseDrag { from, to, button } => format!(
                "Drag with the {} button from ({}, {}) to ({}, {}).",
                button_name(*button),
                from.0,
                from.1,
                to.0,
                to.1
            ),
            ToolCall::MouseScroll { at, dx, dy } => {
                let place = at.map(|(x, y)| format!(" at ({x}, {y})")).unwrap_or_default();
                format!("Scroll{place}: {dy} notches vertically, {dx} horizontally.")
            }
            ToolCall::TypeText { text, expect_window_id } => {
                format!("Type {} into {}.", quote(text, 400), target(expect_window_id))
            }
            ToolCall::KeyCombo { keys, expect_window_id } => {
                format!("Press {} in {}.", combo_label(keys), target(expect_window_id))
            }
            ToolCall::UiTree { window_id, .. } => format!("Read the UI tree of {}.", w(window_id)),
            ToolCall::UiFind { window_id, query, .. } => format!("Search {} for elements ({}).", w(window_id), query.describe()),
            ToolCall::UiClick { window_id, query } => {
                format!("Activate (click) the element ({}) in {}.", query.describe(), w(window_id))
            }
            ToolCall::UiAction { window_id, query, action } => {
                let what = action_verb(action);
                format!("{what} the element ({}) in {}.", query.describe(), w(window_id))
            }
            ToolCall::UiWait { window_id, query, gone, timeout_ms } => format!(
                "Wait up to {timeout_ms} ms for an element ({}) to {} in {}.",
                query.describe(),
                if *gone { "disappear" } else { "appear" },
                w(window_id)
            ),
            ToolCall::UiElementAt { x, y } => format!("Read the UI element at ({x}, {y})."),
            ToolCall::ScreenshotMarks { window_id, .. } => format!("Take a numbered screenshot of {}.", w(window_id)),
            ToolCall::ClickMark { mark, action, resolved } => {
                let what = action_verb(action);
                match resolved {
                    Some(m) => format!(
                        "{what} mark {mark}: {} {:?} in {} (at {}, {}).",
                        m.control_type,
                        m.name,
                        w(&m.window_id),
                        m.bounds.x,
                        m.bounds.y
                    ),
                    None => format!("{what} mark {mark} from the last numbered screenshot."),
                }
            }
            ToolCall::Ocr { target, find, .. } => match find {
                Some(f) => format!("Read text in {} and look for {}.", target.describe(&w), quote(f, 100)),
                None => format!("Read text in {}.", target.describe(&w)),
            },
            ToolCall::MacroRecordStart { name } => format!("Start recording macro {name:?}."),
            ToolCall::MacroRecordStop { discard } => {
                if *discard { "Discard the macro being recorded.".into() } else { "Stop recording and save the macro.".into() }
            }
            ToolCall::MacroList => "List saved macros.".into(),
            ToolCall::MacroRun { name, steps, .. } => match steps {
                Some(steps) => {
                    let mut s = format!("Run macro {name:?} ({} steps):", steps.len());
                    for (i, st) in steps.iter().enumerate().take(25) {
                        let args = truncate_str(&st.arguments.to_string(), 120);
                        s.push_str(&format!("\n  {}. {} {}", i + 1, st.tool, args));
                    }
                    if steps.len() > 25 {
                        s.push_str(&format!("\n  ... and {} more", steps.len() - 25));
                    }
                    s
                }
                None => format!("Run macro {name:?}."),
            },
            ToolCall::MacroDelete { name } => format!("Delete macro {name:?}."),
            ToolCall::EventsSubscribe { kinds } => format!("Watch for desktop events: {}.", kinds.join(", ")),
            ToolCall::EventsUnsubscribe { .. } => "Stop watching desktop events.".into(),
            ToolCall::EventsPoll { .. } => "Read queued desktop events.".into(),

            ToolCall::ListMonitors => "List monitors.".into(),
            ToolCall::LaunchApp { app, args } => {
                if args.is_empty() {
                    format!("Start {app:?}.")
                } else {
                    format!("Start {app:?} with arguments {args:?}.")
                }
            }
            ToolCall::ClipboardGet => "Read the text currently on the clipboard.".into(),
            ToolCall::ClipboardSet { text } => format!("Replace the clipboard with {}.", quote(text, 400)),
            ToolCall::ListProcesses { .. } => "List running processes.".into(),
            ToolCall::RunShell { command, .. } => format!("Run the shell command {}.", quote(command, 1000)),
        }
    }
}


#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub content: Vec<Value>,
    pub structured: Option<Value>,
    pub is_error: bool,
    pub summary: String,
}

impl ToolOutput {
    pub fn error(msg: impl Into<String>) -> Self {
        let m = msg.into();
        Self { content: vec![json!({"type": "text", "text": m})], structured: None, is_error: true, summary: m }
    }

    pub fn json(v: Value, summary: impl Into<String>) -> Self {
        let text = serde_json::to_string_pretty(&v).unwrap_or_default();
        Self {
            content: vec![json!({"type": "text", "text": text})],
            structured: Some(v),
            is_error: false,
            summary: summary.into(),
        }
    }
}

pub struct ExecContext<'a> {
    pub platform: &'a dyn Platform,
    pub control: &'a Control,
    pub policy: &'a Policy,
    pub status: Value,
    pub shared: &'a Shared,
}

pub struct Shared {
    pub platform: Arc<dyn Platform>,
    pub control: Arc<Control>,
    pub marks: Mutex<Vec<Mark>>,
    pub events: Arc<EventHub>,
}

impl Shared {
    pub fn new(platform: Arc<dyn Platform>, control: Arc<Control>) -> Self {
        Self { platform, control, marks: Mutex::new(Vec::new()), events: Arc::new(EventHub::new()) }
    }

    pub fn mark(&self, n: u32) -> Option<Mark> {
        self.marks.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|m| m.mark == n).cloned()
    }
}

fn png_output(img: &Image, meta: Value, extra_text: Option<String>, summary: String) -> Result<ToolOutput, String> {
    let png = encode_png(img)?;
    let mut meta = meta;
    meta["png_bytes"] = json!(png.len());
    let mut content = vec![
        json!({"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(&png), "mimeType": "image/png"}),
        json!({"type": "text", "text": meta.to_string()}),
    ];
    if let Some(t) = extra_text {
        content.push(json!({"type": "text", "text": t}));
    }
    Ok(ToolOutput { content, structured: None, is_error: false, summary: format!("{summary}, {} bytes", png.len()) })
}


fn foreground_guard(p: &dyn Platform, control: &Control, expect: Option<u64>) -> Result<(), String> {
    if control.is_paused() {
        return Err("stopped: deskd was paused by the kill switch".into());
    }
    if let Some(id) = expect {
        if p.foreground_window() != Some(id) {
            return Err(format!("refused: window {id} is not the foreground window"));
        }
    }
    Ok(())
}

fn ok_msg(msg: impl Into<String>) -> ToolOutput {
    let m = msg.into();
    ToolOutput::json(json!({"ok": true, "message": m}), m)
}

pub fn execute(call: &ToolCall, ctx: &ExecContext) -> ToolOutput {
    match run(call, ctx) {
        Ok(out) => out,
        Err(e) => ToolOutput::error(e),
    }
}

fn run(call: &ToolCall, ctx: &ExecContext) -> Result<ToolOutput, String> {
    let p = ctx.platform;
    Ok(match call {
        ToolCall::Status => ToolOutput::json(ctx.status.clone(), "status"),
        ToolCall::CursorPosition => {
            let (x, y) = p.cursor_position()?;
            ToolOutput::json(json!({"x": x, "y": y}), format!("cursor at ({x}, {y})"))
        }
        ToolCall::Screenshot { target, max_width, max_height } => {
            let cap = p.capture(target.resolve(p)?)?;
            let (sw, sh) = (cap.image.width, cap.image.height);
            let (nw, nh, scale) = fit_size(sw, sh, *max_width, *max_height);
            let img = downscale(&cap.image, nw, nh);
            let png = encode_png(&img)?;
            let meta = json!({
                "width": nw, "height": nh,
                "source_width": sw, "source_height": sh,
                "scale": scale,
                "origin_x": cap.origin_x, "origin_y": cap.origin_y,
                "method": cap.method,
                "png_bytes": png.len(),
                "coordinates": "screen_x = origin_x + image_x / scale, screen_y = origin_y + image_y / scale"
            });
            ToolOutput {
                content: vec![
                    json!({"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(&png), "mimeType": "image/png"}),
                    json!({"type": "text", "text": meta.to_string()}),
                ],
                structured: None,
                is_error: false,
                summary: format!("png {nw}x{nh} from {sw}x{sh}, {} bytes", png.len()),
            }
        }
        ToolCall::ListWindows { title_contains } => {
            let mut wins = p.list_windows()?;
            if let Some(f) = title_contains {
                let f = f.to_lowercase();
                wins.retain(|w| w.title.to_lowercase().contains(&f));
            }
            let n = wins.len();
            ToolOutput::json(json!({"windows": wins}), format!("{n} windows"))
        }
        ToolCall::FocusWindow { window_id } => {
            let ok = p.focus_window(*window_id)?;
            let msg = if ok {
                format!("window {window_id} is now the foreground window")
            } else {
                format!("Windows did not grant focus to window {window_id}; it may only be flashing in the taskbar")
            };
            ToolOutput::json(json!({"ok": ok, "message": msg}), msg)
        }
        ToolCall::MoveWindow { window_id, x, y } => {
            let b = p.move_window(*window_id, *x, *y)?;
            ToolOutput::json(json!({"ok": true, "bounds": b}), format!("moved to {b:?}"))
        }
        ToolCall::ResizeWindow { window_id, width, height } => {
            let b = p.resize_window(*window_id, *width, *height)?;
            ToolOutput::json(json!({"ok": true, "bounds": b}), format!("resized to {b:?}"))
        }
        ToolCall::MinimizeWindow { window_id } => {
            p.minimize_window(*window_id)?;
            ok_msg(format!("minimized window {window_id}"))
        }
        ToolCall::MouseMove { x, y } => {
            p.mouse_move(*x, *y)?;
            ok_msg(format!("cursor moved to ({x}, {y})"))
        }
        ToolCall::MouseClick { at, button, count, expect_window_id } => {
            foreground_guard(p, ctx.control, *expect_window_id)?;
            p.mouse_click(*at, *button, *count)?;
            ok_msg(format!("clicked {} x{count} at {at:?}", button_name(*button)))
        }
        ToolCall::MouseDrag { from, to, button } => {
            p.mouse_drag(*from, *to, *button, &|| foreground_guard(p, ctx.control, None))?;
            ok_msg(format!("dragged from {from:?} to {to:?}"))
        }
        ToolCall::MouseScroll { at, dx, dy } => {
            p.mouse_scroll(*at, *dx, *dy)?;
            ok_msg(format!("scrolled dx={dx} dy={dy}"))
        }
        ToolCall::TypeText { text, expect_window_id } => {
            let guard = || foreground_guard(p, ctx.control, *expect_window_id);
            guard()?;
            let n = p.type_text(text, &guard)?;
            ok_msg(format!("typed {n} characters"))
        }
        ToolCall::KeyCombo { keys, expect_window_id } => {
            foreground_guard(p, ctx.control, *expect_window_id)?;
            p.key_combo(keys)?;
            ok_msg(format!("pressed {}", combo_label(keys)))
        }
        ToolCall::UiTree { window_id, max_depth, max_nodes } => {
            let t = p.ui_tree(*window_id, *max_depth, *max_nodes)?;
            let summary = format!("{} nodes{}", t.node_count, if t.truncated { " (truncated)" } else { "" });
            ToolOutput::json(serde_json::to_value(&t).unwrap_or(Value::Null), summary)
        }
        ToolCall::UiFind { window_id, query, limit } => {
            let (hits, truncated) = p.ui_find(*window_id, query, *limit)?;
            let n = hits.len();
            ToolOutput::json(json!({"elements": hits, "search_truncated": truncated}), format!("{n} elements"))
        }
        ToolCall::UiClick { window_id, query } => {
            let r = p.ui_act(*window_id, query, &UiAction::Invoke)?;
            let summary = format!("activated {:?} ({}) via {}", r.element.name, r.element.control_type, r.method);
            ToolOutput::json(serde_json::to_value(&r).unwrap_or(Value::Null), summary)
        }
        ToolCall::UiAction { window_id, query, action } => {
            let r = p.ui_act(*window_id, query, action)?;
            let summary = format!("{:?} on {:?} ({}) via {}", action, r.element.name, r.element.control_type, r.method);
            ToolOutput::json(serde_json::to_value(&r).unwrap_or(Value::Null), summary)
        }
        ToolCall::UiWait { window_id, query, gone, timeout_ms } => {
            let start = Instant::now();
            let deadline = Duration::from_millis(*timeout_ms);
            loop {
                foreground_guard(p, ctx.control, None)?;
                let (hits, _) = p.ui_find(*window_id, query, 1)?;
                let done = if *gone { hits.is_empty() } else { !hits.is_empty() };
                let waited = start.elapsed().as_millis() as u64;
                if done {
                    let v = json!({"found": !hits.is_empty(), "element": hits.into_iter().next(), "waited_ms": waited});
                    break ToolOutput::json(v, format!("condition met after {waited} ms"));
                }
                if start.elapsed() >= deadline {
                    break ToolOutput::error(format!(
                        "timed out after {waited} ms waiting for ({}) to {}",
                        query.describe(),
                        if *gone { "disappear" } else { "appear" }
                    ));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        ToolCall::UiElementAt { x, y } => {
            let n = p.ui_element_at(*x, *y)?;
            let summary = format!("{:?} ({})", n.name, n.control_type);
            ToolOutput::json(serde_json::to_value(&n).unwrap_or(Value::Null), summary)
        }
        ToolCall::ScreenshotMarks { window_id, max_marks, max_width, max_height } => {
            let cap = p.capture(CaptureTarget::Window(*window_id))?;
            let area = Rect { x: cap.origin_x, y: cap.origin_y, width: cap.image.width as i32, height: cap.image.height as i32 };
            let nodes = p.ui_interactive(*window_id, 5000)?;
            let list = marks::select(*window_id, &nodes, area, *max_marks);
            let (sw, sh) = (cap.image.width, cap.image.height);
            let (nw, nh, scale) = fit_size(sw, sh, *max_width, *max_height);
            let pixel = ((3.0 / scale).round() as i32).max(1);
            let mut img = cap.image;
            marks::draw(&mut img, &list, cap.origin_x, cap.origin_y, pixel);
            let img = downscale(&img, nw, nh);
            let listing: Vec<String> = list.iter().map(|m| m.label()).collect();
            let meta = json!({
                "width": nw, "height": nh, "scale": scale,
                "origin_x": cap.origin_x, "origin_y": cap.origin_y,
                "marks": list.len(),
                "coordinates": "screen_x = origin_x + image_x / scale, screen_y = origin_y + image_y / scale"
            });
            let n = list.len();
            *ctx.shared.marks.lock().unwrap_or_else(|e| e.into_inner()) = list;
            let text = if n == 0 { "No interactive elements found.".to_string() } else { listing.join("\n") };
            png_output(&img, meta, Some(text), format!("{n} marks, png {nw}x{nh}"))?
        }
        ToolCall::ClickMark { mark, action, resolved } => {
            let m = resolved.clone().or_else(|| ctx.shared.mark(*mark)).ok_or_else(|| {
                format!("no mark {mark}; call screenshot_marks first (marks are replaced by each screenshot_marks call)")
            })?;
            if ctx.control.is_paused() {
                return Err("stopped: deskd was paused by the kill switch".into());
            }
            let query = UiQuery {
                name: if m.name.is_empty() { None } else { Some(m.name.clone()) },
                control_type: Some(m.control_type.clone()),
                automation_id: None,
                path: Some(m.path.clone()),
                exact: true,
                max_nodes: 5000,
            };
            let r = p.ui_act(m.window_id, &query, action).map_err(|e| {
                format!("{e} (mark {mark} was {}; the window may have changed, take a new screenshot_marks)", m.label())
            })?;
            let summary = format!("{:?} on mark {mark} {:?} via {}", action, r.element.name, r.method);
            ToolOutput::json(serde_json::to_value(&r).unwrap_or(Value::Null), summary)
        }
        ToolCall::Ocr { target, language, find } => {
            let cap = p.capture(target.resolve(p)?)?;
            let text = p.ocr(&cap.image, language.as_deref())?;
            let (ox, oy) = (cap.origin_x, cap.origin_y);
            let shift = |r: Rect| Rect { x: r.x + ox, y: r.y + oy, ..r };
            match find {
                None => {
                    let lines: Vec<Value> = text
                        .lines
                        .iter()
                        .map(|l| {
                            json!({
                                "text": l.text,
                                "bounds": shift(l.bounds),
                                "words": l.words.iter().map(|w| json!({"text": w.text, "bounds": shift(w.bounds)})).collect::<Vec<_>>()
                            })
                        })
                        .collect();
                    let full: Vec<&str> = text.lines.iter().map(|l| l.text.as_str()).collect();
                    let n = lines.len();
                    ToolOutput::json(
                        json!({"language": text.language, "text": full.join("\n"), "lines": lines, "method": cap.method}),
                        format!("{n} lines"),
                    )
                }
                Some(f) => {
                    let needle = f.to_lowercase();
                    let parts: Vec<&str> = needle.split_whitespace().collect();
                    let mut matches = Vec::new();
                    for l in &text.lines {
                        if !l.text.to_lowercase().contains(&needle) {
                            continue;
                        }
                        let ws: Vec<_> = l.words.iter().filter(|w| parts.iter().any(|n| w.text.to_lowercase().contains(n))).collect();
                        let b = if ws.is_empty() {
                            l.bounds
                        } else {
                            let x0 = ws.iter().map(|w| w.bounds.x).min().unwrap_or(0);
                            let y0 = ws.iter().map(|w| w.bounds.y).min().unwrap_or(0);
                            let x1 = ws.iter().map(|w| w.bounds.x + w.bounds.width).max().unwrap_or(0);
                            let y1 = ws.iter().map(|w| w.bounds.y + w.bounds.height).max().unwrap_or(0);
                            Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
                        };
                        let b = shift(b);
                        matches.push(json!({"line": l.text, "bounds": b, "center": {"x": b.x + b.width / 2, "y": b.y + b.height / 2}}));
                    }
                    let n = matches.len();
                    ToolOutput::json(json!({"language": text.language, "find": f, "matches": matches}), format!("{n} matches"))
                }
            }
        }
        ToolCall::EventsSubscribe { kinds } => {
            let now = ctx.shared.events.subscribe(kinds, ctx.shared.platform.clone(), ctx.shared.control.clone());
            let poll = crate::events::POLL_INTERVAL.as_millis() as u64;
            ToolOutput::json(json!({"subscribed": now, "poll_interval_ms": poll}), format!("subscribed {now:?}"))
        }
        ToolCall::EventsUnsubscribe { kinds } => {
            let now = ctx.shared.events.unsubscribe(kinds);
            ToolOutput::json(json!({"subscribed": now}), format!("subscribed {now:?}"))
        }
        ToolCall::EventsPoll { max, wait_ms } => {
            let (evs, dropped) = ctx.shared.events.poll(*max, Duration::from_millis(*wait_ms));
            let n = evs.len();
            let v = json!({"events": evs, "dropped": dropped, "subscribed": ctx.shared.events.subscribed()});
            ToolOutput::json(v, format!("{n} events"))
        }
        ToolCall::MacroRecordStart { .. }
        | ToolCall::MacroRecordStop { .. }
        | ToolCall::MacroList
        | ToolCall::MacroRun { .. }
        | ToolCall::MacroDelete { .. } => return Err("macro tools are handled by the server".into()),
        ToolCall::ListMonitors => {
            let m = p.monitors()?;
            let n = m.len();
            ToolOutput::json(json!({"monitors": m}), format!("{n} monitors"))
        }
        ToolCall::LaunchApp { app, args } => {
            let entry = ctx
                .policy
                .match_launch(app)
                .ok_or_else(|| format!("{app:?} is not in the launch allow list"))?;
            let child = Command::new(&entry)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("failed to start {entry}: {e}"))?;
            let pid = child.id();
            ToolOutput::json(json!({"ok": true, "program": entry, "pid": pid}), format!("started {entry} pid {pid}"))
        }
        ToolCall::ClipboardGet => {
            let c = p.clipboard_get()?;
            let summary = format!(
                "{} chars of text, {} formats",
                c.text.as_ref().map(|t| t.chars().count()).unwrap_or(0),
                c.format_count
            );
            ToolOutput::json(serde_json::to_value(&c).unwrap_or(Value::Null), summary)
        }
        ToolCall::ClipboardSet { text } => {
            p.clipboard_set(text)?;
            ok_msg(format!("clipboard set ({} chars)", text.chars().count()))
        }
        ToolCall::ListProcesses { name_contains } => {
            let mut ps = p.list_processes()?;
            if let Some(f) = name_contains {
                let f = f.to_lowercase();
                ps.retain(|x| x.name.to_lowercase().contains(&f));
            }
            let n = ps.len();
            ToolOutput::json(json!({"processes": ps}), format!("{n} processes"))
        }
        ToolCall::RunShell { command, timeout_secs } => {
            let t = Duration::from_secs(timeout_secs.unwrap_or(ctx.policy.shell.timeout_secs));
            run_shell(command, t)?
        }
    })
}

const MAX_OUTPUT: usize = 64 * 1024;

fn read_capped(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < MAX_OUTPUT {
                        let take = n.min(MAX_OUTPUT - buf.len());
                        buf.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

fn run_shell(command: &str, timeout: Duration) -> Result<ToolOutput, String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd.exe");
        c.arg("/D").arg("/S").arg("/C").raw_arg(format!("\"{command}\""));
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(command);
        c
    };
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to start shell: {e}"))?;
    let out = read_capped(child.stdout.take().expect("stdout is piped"));
    let err = read_capped(child.stderr.take().expect("stderr is piped"));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("wait failed: {e}")),
        }
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    let timed_out = status.is_none();
    let code = status.and_then(|s| s.code());
    let v = json!({"exit_code": code, "timed_out": timed_out, "stdout": stdout, "stderr": stderr});
    let mut o = ToolOutput::json(v, format!("exit {code:?}, timed_out {timed_out}"));
    o.is_error = timed_out || code != Some(0);
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_has_a_definition_and_schema() {
        let list = tool_list();
        let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, TOOL_NAMES);
        for t in &list {
            assert_eq!(t["inputSchema"]["type"], "object");
            assert!(t["description"].as_str().unwrap().len() > 10);
        }
    }

    #[test]
    fn parse_rejects_unknown_and_bad_args() {
        assert_eq!(parse("nope", &json!({})).unwrap_err(), ParseError::UnknownTool("nope".into()));
        let bad = |n: &str, v: Value| matches!(parse(n, &v), Err(ParseError::InvalidArgs(_)));
        assert!(bad("mouse_move", json!({"x": 1})));
        assert!(bad("mouse_move", json!({"x": 1, "y": 2, "z": 3})));
        assert!(bad("mouse_click", json!({"x": 1})));
        assert!(bad("mouse_click", json!({"count": 9})));
        assert!(bad("key_combo", json!({"keys": "ctrl+"})));
        assert!(bad("type_text", json!({"text": "x".repeat(MAX_TEXT + 1)})));
        assert!(bad("focus_window", json!({"window_id": 0})));
        assert!(bad("status", json!([1])));
        assert!(bad("mouse_scroll", json!({})));
    }

    #[test]
    fn screenshot_defaults_to_downscale() {
        match parse("screenshot", &json!({})).unwrap() {
            ToolCall::Screenshot { max_width, max_height, .. } => {
                assert_eq!((max_width, max_height), (Some(DEFAULT_LONG_EDGE), Some(DEFAULT_LONG_EDGE)))
            }
            _ => panic!(),
        }
        match parse("screenshot", &json!({"full_resolution": true})).unwrap() {
            ToolCall::Screenshot { max_width, max_height, .. } => assert_eq!((max_width, max_height), (None, None)),
            _ => panic!(),
        }
    }

    #[test]
    fn describe_is_specific() {
        let t = |_: u64| "Untitled - Notepad".to_string();
        let c = parse("type_text", &json!({"text": "hello", "expect_window_id": 5})).unwrap();
        assert_eq!(c.describe(&t), "Type \"hello\" into window 5 (Untitled - Notepad).");
        let c = parse("mouse_click", &json!({"x": 3, "y": 4, "count": 2})).unwrap();
        assert_eq!(c.describe(&t), "Double-click the left mouse button at (3, 4).");
        let c = parse("key_combo", &json!({"keys": "Ctrl+S"})).unwrap();
        assert_eq!(c.describe(&t), "Press ctrl+s in the foreground window.");
    }

    #[test]
    fn shell_runs_and_times_out() {
        let ok = run_shell("echo deskd-ok", Duration::from_secs(10)).unwrap();
        assert!(!ok.is_error);
        assert!(ok.structured.as_ref().unwrap()["stdout"].as_str().unwrap().contains("deskd-ok"));
        #[cfg(windows)]
        let slow = "ping -n 6 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let slow = "sleep 5";
        let t = run_shell(slow, Duration::from_millis(300)).unwrap();
        assert!(t.is_error);
        assert_eq!(t.structured.as_ref().unwrap()["timed_out"], true);
    }
}
