use serde::Serialize;

use crate::image::Image;
use crate::platform::{Rect, UiNode};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Mark {
    pub mark: u32,
    pub window_id: u64,
    pub path: String,
    pub name: String,
    pub control_type: String,
    pub bounds: Rect,
}

impl Mark {
    pub fn from_node(mark: u32, window_id: u64, n: &UiNode) -> Self {
        Mark {
            mark,
            window_id,
            path: n.path.clone(),
            name: n.name.clone(),
            control_type: n.control_type.clone(),
            bounds: n.bounds,
        }
    }

    pub fn label(&self) -> String {
        if self.name.is_empty() {
            format!("#{} {}", self.mark, self.control_type)
        } else {
            format!("#{} {} {:?}", self.mark, self.control_type, self.name)
        }
    }
}

const PALETTE: [[u8; 3]; 6] = [[220, 38, 38], [37, 99, 235], [22, 163, 74], [202, 138, 4], [147, 51, 234], [8, 145, 178]];

const DIGITS: [[u8; 7]; 10] = [
    [0x70, 0x88, 0x98, 0xA8, 0xC8, 0x88, 0x70],
    [0x20, 0x60, 0x20, 0x20, 0x20, 0x20, 0x70],
    [0x70, 0x88, 0x08, 0x10, 0x20, 0x40, 0xF8],
    [0xF8, 0x10, 0x20, 0x10, 0x08, 0x88, 0x70],
    [0x10, 0x30, 0x50, 0x90, 0xF8, 0x10, 0x10],
    [0xF8, 0x80, 0xF0, 0x08, 0x08, 0x88, 0x70],
    [0x30, 0x40, 0x80, 0xF0, 0x88, 0x88, 0x70],
    [0xF8, 0x08, 0x10, 0x20, 0x40, 0x40, 0x40],
    [0x70, 0x88, 0x88, 0x70, 0x88, 0x88, 0x70],
    [0x70, 0x88, 0x88, 0x78, 0x08, 0x10, 0x60],
];

fn put(img: &mut Image, x: i32, y: i32, c: [u8; 3]) {
    if x < 0 || y < 0 || x >= img.width as i32 || y >= img.height as i32 {
        return;
    }
    let i = ((y as u32 * img.width + x as u32) * 4) as usize;
    img.rgba[i..i + 3].copy_from_slice(&c);
    img.rgba[i + 3] = 255;
}

fn fill(img: &mut Image, x: i32, y: i32, w: i32, h: i32, c: [u8; 3]) {
    for yy in y..y + h {
        for xx in x..x + w {
            put(img, xx, yy, c);
        }
    }
}

fn outline(img: &mut Image, r: Rect, t: i32, c: [u8; 3]) {
    fill(img, r.x, r.y, r.width, t, c);
    fill(img, r.x, r.y + r.height - t, r.width, t, c);
    fill(img, r.x, r.y, t, r.height, c);
    fill(img, r.x + r.width - t, r.y, t, r.height, c);
}

fn text_width(n: u32, s: i32) -> i32 {
    n.to_string().len() as i32 * 6 * s - s
}

fn draw_number(img: &mut Image, n: u32, x: i32, y: i32, s: i32, c: [u8; 3]) {
    for (k, ch) in n.to_string().bytes().enumerate() {
        let glyph = DIGITS[(ch - b'0') as usize];
        let gx = x + k as i32 * 6 * s;
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if bits & (0x80 >> col) != 0 {
                    fill(img, gx + col * s, y + row as i32 * s, s, s, c);
                }
            }
        }
    }
}

pub fn draw(img: &mut Image, marks: &[Mark], origin_x: i32, origin_y: i32, pixel: i32) {
    let s = pixel.max(1);
    let t = s.max(2);
    for m in marks {
        let c = PALETTE[(m.mark as usize - 1) % PALETTE.len()];
        let r = Rect { x: m.bounds.x - origin_x, y: m.bounds.y - origin_y, width: m.bounds.width, height: m.bounds.height };
        outline(img, r, t, c);
        let (lw, lh) = (text_width(m.mark, s) + 2 * s, 7 * s + 2 * s);
                let (lx, ly) = if r.height >= lh * 2 { (r.x, r.y) } else { (r.x, (r.y - lh).max(0)) };
        fill(img, lx, ly, lw, lh, c);
        draw_number(img, m.mark, lx + s, ly + s, s, [255, 255, 255]);
    }
}

pub fn select(window_id: u64, nodes: &[UiNode], area: Rect, max: usize) -> Vec<Mark> {
    let mut v: Vec<&UiNode> = nodes
        .iter()
        .filter(|n| n.bounds.width > 2 && n.bounds.height > 2)
        .filter(|n| {
            n.bounds.x < area.x + area.width
                && n.bounds.y < area.y + area.height
                && n.bounds.x + n.bounds.width > area.x
                && n.bounds.y + n.bounds.height > area.y
        })
        .collect();
    v.sort_by_key(|n| (n.bounds.y / 8, n.bounds.x));
    let mut seen: Vec<Rect> = Vec::new();
    let mut out = Vec::new();
    for n in v {
        if seen.iter().any(|r| *r == n.bounds) {
            continue;
        }
        seen.push(n.bounds);
        out.push(Mark::from_node(out.len() as u32 + 1, window_id, n));
        if out.len() >= max {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, x: i32, y: i32, w: i32, h: i32) -> UiNode {
        UiNode {
            path: format!("0.{x}"),
            name: name.into(),
            control_type: "Button".into(),
            automation_id: String::new(),
            bounds: Rect { x, y, width: w, height: h },
            enabled: true,
            offscreen: false,
            children: vec![],
        }
    }

    #[test]
    fn select_orders_filters_and_dedups() {
        let area = Rect { x: 0, y: 0, width: 100, height: 100 };
        let nodes = vec![
            node("b", 50, 10, 20, 20),
            node("a", 5, 12, 20, 20),
            node("dup", 5, 12, 20, 20),
            node("outside", 500, 500, 20, 20),
            node("tiny", 1, 1, 2, 2),
            node("c", 5, 60, 20, 20),
        ];
        let m = select(7, &nodes, area, 10);
        let names: Vec<&str> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!(m.iter().map(|m| m.mark).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(select(7, &nodes, area, 2).len(), 2);
    }

    #[test]
    fn draw_marks_boxes_and_digits() {
        let mut img = Image::new(60, 40, vec![0; 60 * 40 * 4]);
        let marks = vec![Mark { mark: 12, window_id: 1, path: "0".into(), name: "x".into(), control_type: "Button".into(), bounds: Rect { x: 110, y: 210, width: 40, height: 30 } }];
        draw(&mut img, &marks, 100, 200, 1);
        let px = |x: u32, y: u32| {
            let i = ((y * 60 + x) * 4) as usize;
            [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2]]
        };
                assert_eq!(px(10, 39), PALETTE[(12 - 1) % PALETTE.len()]);
        assert_eq!(px(49, 25), PALETTE[(12 - 1) % PALETTE.len()]);
                let white = (10..25).flat_map(|x| (10..20).map(move |y| (x, y))).filter(|&(x, y)| px(x, y) == [255, 255, 255]).count();
        assert!(white > 10, "{white}");
                assert_eq!(px(30, 30), [0, 0, 0]);
    }
}
