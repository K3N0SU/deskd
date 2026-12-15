
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Accessibility::*;
use windows::core::BSTR;

use super::rect_of;
use crate::platform::{PResult, Rect, UiAction, UiActResult, UiNode, UiQuery, UiTree};

fn automation() -> PResult<IUIAutomation> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("UI Automation unavailable: {}", e.message()))
    }
}

pub fn control_type_name(id: i32) -> &'static str {
    const NAMES: [&str; 41] = [
        "Button", "Calendar", "CheckBox", "ComboBox", "Edit", "Hyperlink", "Image", "ListItem", "List", "Menu",
        "MenuBar", "MenuItem", "ProgressBar", "RadioButton", "ScrollBar", "Slider", "Spinner", "StatusBar", "Tab",
        "TabItem", "Text", "ToolBar", "ToolTip", "Tree", "TreeItem", "Custom", "Group", "Thumb", "DataGrid",
        "DataItem", "Document", "SplitButton", "Window", "Pane", "Header", "HeaderItem", "Table", "TitleBar",
        "Separator", "SemanticZoom", "AppBar",
    ];
    id.checked_sub(50000).and_then(|i| NAMES.get(i as usize)).copied().unwrap_or("Unknown")
}

pub fn is_interactive(control_type: &str) -> bool {
    matches!(
        control_type,
        "Button" | "CheckBox" | "ComboBox" | "Edit" | "Hyperlink" | "ListItem" | "MenuItem" | "RadioButton"
            | "Slider" | "Spinner" | "SplitButton" | "TabItem" | "TreeItem" | "DataItem" | "Document"
    )
}

fn node_of(el: &IUIAutomationElement, path: &str) -> UiNode {
    unsafe {
        let name = el.CurrentName().map(|b| String::from_utf16_lossy(&b)).unwrap_or_default();
        let control_type = el.CurrentControlType().map(|c| control_type_name(c.0)).unwrap_or("Unknown").to_string();
        let automation_id = el.CurrentAutomationId().map(|b| String::from_utf16_lossy(&b)).unwrap_or_default();
        let bounds = el.CurrentBoundingRectangle().map(rect_of).unwrap_or(Rect { x: 0, y: 0, width: 0, height: 0 });
        let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
        let offscreen = el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
        UiNode { path: path.to_string(), name, control_type, automation_id, bounds, enabled, offscreen, children: vec![] }
    }
}

fn child_path(parent: &str, i: usize) -> String {
    if parent.is_empty() { i.to_string() } else { format!("{parent}.{i}") }
}

struct Walk<'a> {
    walker: &'a IUIAutomationTreeWalker,
    budget: u32,
    count: u32,
    truncated: bool,
}

impl Walk<'_> {
    fn children(&self, el: &IUIAutomationElement) -> Vec<IUIAutomationElement> {
        let mut out = Vec::new();
        unsafe {
            let mut cur = self.walker.GetFirstChildElement(el).ok();
            while let Some(c) = cur {
                cur = self.walker.GetNextSiblingElement(&c).ok();
                out.push(c);
                if out.len() > 10_000 {
                    break;
                }
            }
        }
        out
    }

    fn build(&mut self, el: &IUIAutomationElement, path: &str, depth: u32) -> UiNode {
        let mut node = node_of(el, path);
        self.count += 1;
        if depth == 0 {
            if unsafe { self.walker.GetFirstChildElement(el) }.is_ok() {
                self.truncated = true;
            }
            return node;
        }
        for (i, c) in self.children(el).iter().enumerate() {
            if self.count >= self.budget {
                self.truncated = true;
                break;
            }
            let p = child_path(path, i);
            node.children.push(self.build(c, &p, depth - 1));
        }
        node
    }

    fn visit(&mut self, el: &IUIAutomationElement, path: &str, f: &mut dyn FnMut(&IUIAutomationElement, &str) -> bool) -> bool {
        self.count += 1;
        if self.count > self.budget {
            self.truncated = true;
            return false;
        }
        if !f(el, path) {
            return false;
        }
        for (i, c) in self.children(el).iter().enumerate() {
            if !self.visit(c, &child_path(path, i), f) {
                return false;
            }
        }
        true
    }
}

fn root_and_walker(h: HWND) -> PResult<(IUIAutomationElement, IUIAutomationTreeWalker)> {
    let a = automation()?;
    unsafe {
        let root = a.ElementFromHandle(h).map_err(|e| format!("ElementFromHandle failed: {}", e.message()))?;
        let walker = a.ControlViewWalker().map_err(|e| format!("ControlViewWalker failed: {}", e.message()))?;
        Ok((root, walker))
    }
}

pub fn tree(h: HWND, max_depth: u32, max_nodes: u32) -> PResult<UiTree> {
    let (root, walker) = root_and_walker(h)?;
    let mut w = Walk { walker: &walker, budget: max_nodes, count: 0, truncated: false };
    let root = w.build(&root, "", max_depth);
    Ok(UiTree { root, node_count: w.count, truncated: w.truncated })
}

fn matches(node: &UiNode, q: &UiQuery) -> bool {
    if let Some(name) = &q.name {
        let (n, want) = (node.name.to_lowercase(), name.to_lowercase());
        let ok = if q.exact { n == want } else { n.contains(&want) };
        if !ok {
            return false;
        }
    }
    if let Some(ct) = &q.control_type {
        if !node.control_type.eq_ignore_ascii_case(ct) {
            return false;
        }
    }
    if let Some(aid) = &q.automation_id {
        if node.automation_id != *aid {
            return false;
        }
    }
    true
}

fn by_path(walker: &IUIAutomationTreeWalker, root: &IUIAutomationElement, path: &str) -> PResult<IUIAutomationElement> {
    let mut cur = root.clone();
    if path.is_empty() {
        return Ok(cur);
    }
    for part in path.split('.') {
        let idx: usize = part.parse().map_err(|_| format!("bad element path {path:?}"))?;
        let mut child = unsafe { walker.GetFirstChildElement(&cur) }.ok();
        for _ in 0..idx {
            child = child.and_then(|c| unsafe { walker.GetNextSiblingElement(&c) }.ok());
        }
        cur = child.ok_or_else(|| format!("element path {path:?} no longer exists (the UI changed; call ui_tree again)"))?;
    }
    Ok(cur)
}

pub fn find_all(h: HWND, q: &UiQuery, limit: usize) -> PResult<(Vec<UiNode>, bool)> {
    let (root, walker) = root_and_walker(h)?;
    if let Some(p) = &q.path {
        let el = by_path(&walker, &root, p)?;
        let node = node_of(&el, p);
        return Ok((if matches(&node, q) { vec![node] } else { vec![] }, false));
    }
    let mut out = Vec::new();
    let mut w = Walk { walker: &walker, budget: q.max_nodes, count: 0, truncated: false };
    w.visit(&root, "", &mut |el, path| {
        let n = node_of(el, path);
        if matches(&n, q) {
            out.push(n);
        }
        out.len() < limit
    });
    Ok((out, w.truncated))
}

fn find_one(h: HWND, q: &UiQuery) -> PResult<(IUIAutomationElement, UiNode)> {
    let (root, walker) = root_and_walker(h)?;
    if let Some(p) = &q.path {
        let el = by_path(&walker, &root, p)?;
        let node = node_of(&el, p);
        if !matches(&node, q) {
            return Err(format!("element at path {p:?} does not match the other criteria"));
        }
        return Ok((el, node));
    }
    let mut found: Option<(IUIAutomationElement, UiNode)> = None;
    let mut fallback: Option<(IUIAutomationElement, UiNode)> = None;
    let mut w = Walk { walker: &walker, budget: q.max_nodes, count: 0, truncated: false };
    w.visit(&root, "", &mut |el, path| {
        let n = node_of(el, path);
        if matches(&n, q) {
            if n.enabled && !n.offscreen {
                found = Some((el.clone(), n));
                return false;
            }
            if fallback.is_none() {
                fallback = Some((el.clone(), n));
            }
        }
        true
    });
    found.or(fallback).ok_or_else(|| format!("no element matches {}", q.describe()))
}

fn toggle_name(s: ToggleState) -> String {
    match s.0 {
        0 => "off",
        1 => "on",
        _ => "indeterminate",
    }
    .to_string()
}

pub fn act(h: HWND, q: &UiQuery, action: &UiAction, mouse_click: &dyn Fn(i32, i32) -> PResult<()>) -> PResult<UiActResult> {
    let (el, node) = find_one(h, q)?;
    if !node.enabled && !matches!(action, UiAction::GetValue) {
        return Err(format!("element {:?} ({}) is disabled", node.name, node.control_type));
    }
    let mut res = UiActResult { element: node.clone(), method: String::new(), value: None, toggle_state: None };
    unsafe {
        match action {
            UiAction::Invoke => match el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                Ok(p) => {
                    p.Invoke().map_err(|e| format!("Invoke failed: {}", e.message()))?;
                    res.method = "invoke".into();
                }
                Err(_) => {
                    let b = node.bounds;
                    if b.width <= 0 || b.height <= 0 || node.offscreen {
                        return Err("element has no Invoke pattern and is not visible on screen".into());
                    }
                    mouse_click(b.x + b.width / 2, b.y + b.height / 2)?;
                    res.method = "mouse".into();
                }
            },
            UiAction::Toggle => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .map_err(|_| "element does not support Toggle".to_string())?;
                p.Toggle().map_err(|e| format!("Toggle failed: {}", e.message()))?;
                res.method = "toggle".into();
                res.toggle_state = p.CurrentToggleState().ok().map(toggle_name);
            }
            UiAction::SetValue(v) => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .map_err(|_| "element does not support Value".to_string())?;
                if p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                    return Err("element value is read-only".into());
                }
                p.SetValue(&BSTR::from(v.as_str())).map_err(|e| format!("SetValue failed: {}", e.message()))?;
                res.method = "value".into();
                res.value = p.CurrentValue().ok().map(|b| String::from_utf16_lossy(&b));
            }
            UiAction::GetValue => {
                if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
                    res.value = p.CurrentValue().ok().map(|b| String::from_utf16_lossy(&b));
                }
                if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                    res.toggle_state = p.CurrentToggleState().ok().map(toggle_name);
                }
                if res.value.is_none() && res.toggle_state.is_none() {
                    res.value = Some(node.name.clone());
                }
                res.method = "read".into();
            }
            UiAction::Focus => {
                el.SetFocus().map_err(|e| format!("SetFocus failed: {}", e.message()))?;
                res.method = "focus".into();
            }
            UiAction::Expand | UiAction::Collapse => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .map_err(|_| "element does not support ExpandCollapse".to_string())?;
                if matches!(action, UiAction::Expand) { p.Expand() } else { p.Collapse() }
                    .map_err(|e| format!("ExpandCollapse failed: {}", e.message()))?;
                res.method = "expand_collapse".into();
            }
            UiAction::Select => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .map_err(|_| "element does not support SelectionItem".to_string())?;
                p.Select().map_err(|e| format!("Select failed: {}", e.message()))?;
                res.method = "select".into();
            }
        }
    }
    Ok(res)
}

pub fn element_at(x: i32, y: i32) -> PResult<UiNode> {
    let a = automation()?;
    unsafe {
        let el = a.ElementFromPoint(POINT { x, y }).map_err(|e| format!("ElementFromPoint failed: {}", e.message()))?;
        Ok(node_of(&el, ""))
    }
}

pub fn interactive(h: HWND, max_nodes: u32) -> PResult<Vec<UiNode>> {
    let (root, walker) = root_and_walker(h)?;
    let mut out = Vec::new();
    let mut w = Walk { walker: &walker, budget: max_nodes, count: 0, truncated: false };
    w.visit(&root, "", &mut |el, path| {
        let n = node_of(el, path);
        if is_interactive(&n.control_type) && n.enabled && !n.offscreen && n.bounds.width > 2 && n.bounds.height > 2 {
            out.push(n);
        }
        out.len() < 300
    });
    Ok(out)
}
