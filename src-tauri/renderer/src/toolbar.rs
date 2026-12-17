use crate::annotate::{
    self, Annotation, Layer, Style, TextEngine, Tool, FONT_SIZES, OPACITIES, PALETTE,
    STROKE_WIDTHS,
};
use overlay_proto::{FrameShm, MonitorFrame, Rect, SharedImage};
use std::ops::Range;
use std::sync::Arc;

pub const TOOLBAR_H: f32 = 34.0;
pub const ROW_H: f32 = 30.0;
pub const PAD: f32 = 6.0;

#[derive(Clone)]
pub struct Item {
    pub annotation: Annotation,
    pub layer: Option<Layer>,
    pub image: Option<Arc<gpui::RenderImage>>,
}

pub struct TextEdit {
    /// 全局物理坐标（文本左上角）
    pub anchor: (f64, f64),
    /// 创建该文字标注的显示器缩放因子（逻辑字号换算为物理像素）
    pub scale: f32,
    pub text: String,
    /// UTF-16 range of IME marked text
    pub marked: Option<Range<usize>>,
}

pub struct HistoryView {
    pub image: Arc<gpui::RenderImage>,
    pub pixels: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub monitor: usize,
}

#[derive(Clone, Debug)]
pub enum Btn {
    Tool(Tool),
    Undo,
    Redo,
    LongScreenshot,
    Pin,
    Save,
    Copy,
    Ocr,
    Cancel,
    Color(usize),
    Width(usize),
    Opacity(usize),
    FontSize(usize),
    Bold,
    Italic,
    ConfirmHistory(bool),
}

#[derive(Clone, Debug)]
pub struct HitBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub btn: Btn,
    pub active: bool,
    pub label: String,
    pub swatch: Option<[u8; 3]>,
}

pub struct ToolbarLayout {
    pub monitor: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub boxes: Vec<HitBox>,
    pub confirm_boxes: Vec<HitBox>,
}

impl ToolbarLayout {
    pub fn hit(&self, lx: f32, ly: f32) -> Option<Btn> {
        for b in self.boxes.iter().chain(self.confirm_boxes.iter()) {
            if b.label == "__panel__" {
                continue;
            }
            if lx >= b.x && ly >= b.y && lx <= b.x + b.w && ly <= b.y + b.h {
                return Some(b.btn.clone());
            }
        }
        None
    }

    /// 指针是否落在工具栏/确认面板空白处（吞掉点击，避免穿透到画布）
    pub fn panel_contains(&self, lx: f32, ly: f32) -> bool {
        let in_panel = lx >= self.x && ly >= self.y && lx <= self.x + self.w && ly <= self.y + self.h;
        let in_confirm = self.confirm_boxes.iter().any(|b| {
            b.label == "__panel__"
                && lx >= b.x
                && ly >= b.y
                && lx <= b.x + b.w
                && ly <= b.y + b.h
        });
        in_panel || in_confirm
    }
}

pub struct ToolbarState {
    pub enabled: bool,
    pub selection: Option<Rect>,
    pub active_tool: Option<Tool>,
    pub style: Style,
    pub annotations: Vec<Item>,
    pub undone: Vec<Annotation>,
    pub draft: Option<Annotation>,
    pub selected: Option<usize>,
    pub picking: bool,
    pub toast: Option<(String, u64)>,
    pub history: Option<HistoryView>,
    pub history_pending: bool,
    pub history_request_id: u64,
    pub history_monitor: Option<usize>,
    pub confirm_history: Option<i32>,
    pub text_edit: Option<TextEdit>,
    pub sel_drag: Option<SelDrag>,
    pub annot_drag: Option<(usize, (f64, f64))>,
    pub action_pending: bool,
    pub pending_shms: Vec<FrameShm>,
    pub engine: TextEngine,
    pub last_click_ms: u64,
}

#[derive(Clone, Copy, Debug)]
pub enum SelDrag {
    Move { last: (f64, f64) },
    Resize { anchor: (f64, f64) },
}

impl ToolbarState {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            selection: None,
            active_tool: None,
            style: Style::default(),
            annotations: Vec::new(),
            undone: Vec::new(),
            draft: None,
            selected: None,
            picking: false,
            toast: None,
            history: None,
            history_pending: false,
            history_request_id: 0,
            history_monitor: None,
            confirm_history: None,
            text_edit: None,
            sel_drag: None,
            annot_drag: None,
            action_pending: false,
            pending_shms: Vec::new(),
            engine: TextEngine::new(),
            last_click_ms: 0,
        }
    }

    pub fn is_history(&self) -> bool {
        self.history.is_some()
    }

    pub fn reset_frame_state(&mut self) {
        self.selection = None;
        self.annotations.clear();
        self.undone.clear();
        self.draft = None;
        self.selected = None;
        self.text_edit = None;
        self.picking = false;
        self.sel_drag = None;
        self.annot_drag = None;
        self.confirm_history = None;
        self.action_pending = false;
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, now_ms: u64) {
        self.toast = Some((msg.into(), now_ms));
    }

    pub fn add_annotation(&mut self, a: Annotation, tiles: &[annotate::SourceTile]) {
        self.undone.clear();
        self.annotations.push(Item {
            annotation: a,
            layer: None,
            image: None,
        });
        self.refresh_item(self.annotations.len() - 1, tiles);
    }

    pub fn refresh_item(&mut self, idx: usize, tiles: &[annotate::SourceTile]) {
        if idx >= self.annotations.len() {
            return;
        }
        let a = self.annotations[idx].annotation.clone();
        let layer = a.build_layer(&|gx, gy| annotate::sample_source(tiles, gx, gy), &mut self.engine);
        let image = layer.to_image();
        self.annotations[idx].layer = Some(layer);
        self.annotations[idx].image = Some(image);
    }

    pub fn refresh_all_layers(&mut self, tiles: &[annotate::SourceTile]) {
        for idx in 0..self.annotations.len() {
            self.refresh_item(idx, tiles);
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(item) = self.annotations.pop() else {
            return false;
        };
        self.undone.push(item.annotation);
        self.selected = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(a) = self.undone.pop() else {
            return false;
        };
        self.annotations.push(Item {
            annotation: a,
            layer: None,
            image: None,
        });
        true
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(idx) = self.selected.take() else {
            return false;
        };
        if idx >= self.annotations.len() {
            return false;
        }
        let item = self.annotations.remove(idx);
        self.undone.push(item.annotation);
        true
    }

    pub fn hit_annotation(&mut self, p: (f64, f64)) -> Option<usize> {
        for idx in (0..self.annotations.len()).rev() {
            let a = &self.annotations[idx].annotation;
            if a.contains(p, &mut self.engine) {
                return Some(idx);
            }
        }
        None
    }

    pub fn move_annotation(&mut self, idx: usize, dx: f64, dy: f64, tiles: &[annotate::SourceTile]) {
        if idx >= self.annotations.len() {
            return;
        }
        self.annotations[idx].annotation.translate(dx, dy);
        self.refresh_item(idx, tiles);
    }

    pub fn finish_text_edit(&mut self, tiles: &[annotate::SourceTile]) -> bool {
        let Some(edit) = self.text_edit.take() else {
            return false;
        };
        let text = edit.text.trim_end_matches('\n').to_string();
        if text.is_empty() {
            return false;
        }
        let mut physical = self.style;
        physical.font_size *= edit.scale;
        physical.stroke_width *= edit.scale;
        let mut a = Annotation::new(Tool::Text, edit.anchor, &physical);
        a.text = text;
        a.end = edit.anchor;
        self.add_annotation(a, tiles);
        true
    }

    pub fn layers(&self) -> Vec<Layer> {
        self.annotations
            .iter()
            .filter_map(|item| item.layer.clone())
            .collect()
    }

    pub fn compose(&self, tiles: &[annotate::SourceTile], rect: Rect, with_annotations: bool) -> Result<Vec<u8>, String> {
        let layers = if with_annotations {
            self.layers()
        } else {
            Vec::new()
        };
        annotate::compose_selection(tiles, (rect.x, rect.y, rect.width, rect.height), &layers, with_annotations)
    }

    /// 把合图载入共享内存，返回给宿主的描述符；映射由 pending_shms 持有到下次动作/会话结束
    pub fn shared_image(&mut self, pixels: Vec<u8>, w: u32, h: u32) -> Result<SharedImage, String> {
        let (shm, shm_id) = FrameShm::create(&pixels)?;
        self.pending_shms.push(shm);
        Ok(SharedImage {
            shm_id,
            byte_len: pixels.len(),
            width: w,
            height: h,
        })
    }

    pub fn clear_pending_shms(&mut self) {
        self.pending_shms.clear();
    }
}

/// 工具栏所属显示器：选区中心所在屏；无选区时取光标屏
pub fn owner_monitor(selection: Option<Rect>, monitors: &[MonitorFrame], cursor_monitor: usize) -> usize {
    let Some(sel) = selection else {
        return cursor_monitor.min(monitors.len().saturating_sub(1));
    };
    let cx = sel.x + sel.width / 2.0;
    let cy = sel.y + sel.height / 2.0;
    for (i, m) in monitors.iter().enumerate() {
        if cx >= m.x as f64
            && cx < (m.x + m.width as i32) as f64
            && cy >= m.y as f64
            && cy < (m.y + m.height as i32) as f64
        {
            return i;
        }
    }
    cursor_monitor.min(monitors.len().saturating_sub(1))
}

/// 计算工具栏在指定显示器窗口内的逻辑像素布局
pub fn layout(
    state: &ToolbarState,
    monitors: &[MonitorFrame],
    owner: usize,
) -> Option<ToolbarLayout> {
    let m = monitors.get(owner)?;
    let sel = state.selection?;
    let scale = m.scale.max(0.01) as f32;
    let logical_w = m.width as f32 / scale;
    let logical_h = m.height as f32 / scale;
    let sel_x = (sel.x - m.x as f64) as f32 / scale;
    let sel_y = (sel.y - m.y as f64) as f32 / scale;
    let sel_h = sel.height as f32 / scale;

    let rows: Vec<Vec<(Btn, f32, String, Option<[u8; 3]>)>> = vec![
        Tool::ALL
            .iter()
            .map(|&t| (Btn::Tool(t), 44.0, t.label().to_string(), None))
            .collect(),
        vec![
            (Btn::Undo, 40.0, "撤销".to_string(), None),
            (Btn::Redo, 40.0, "重做".to_string(), None),
            (Btn::LongScreenshot, 56.0, "长截图".to_string(), None),
            (Btn::Pin, 40.0, "贴图".to_string(), None),
            (Btn::Save, 40.0, "保存".to_string(), None),
            (Btn::Copy, 40.0, "复制".to_string(), None),
            (Btn::Ocr, 40.0, "识别".to_string(), None),
            (Btn::Cancel, 40.0, "取消".to_string(), None),
        ],
        {
            let mut row: Vec<(Btn, f32, String, Option<[u8; 3]>)> = Vec::new();
            for (i, c) in PALETTE.iter().enumerate() {
                row.push((Btn::Color(i), 20.0, String::new(), Some(*c)));
            }
            for (i, w) in STROKE_WIDTHS.iter().enumerate() {
                row.push((Btn::Width(i), 22.0, format!("{w:.0}"), None));
            }
            for (i, _) in FONT_SIZES.iter().enumerate() {
                row.push((Btn::FontSize(i), 26.0, format!("{:.0}", FONT_SIZES[i]), None));
            }
            row.push((Btn::Bold, 24.0, "B".to_string(), None));
            row.push((Btn::Italic, 24.0, "I".to_string(), None));
            row
        },
    ];

    let row_width = |row: &[(Btn, f32, String, Option<[u8; 3]>)], gap: f32| -> f32 {
        row.iter().map(|(_, w, _, _)| *w).sum::<f32>() + gap * (row.len().saturating_sub(1) as f32)
    };
    let gap = 2.0;
    let mut panel_w = 0.0f32;
    for (i, row) in rows.iter().enumerate() {
        panel_w = panel_w.max(row_width(row, if i == 2 { 2.0 } else { gap }));
    }
    panel_w = (panel_w + PAD * 2.0).min((logical_w - 8.0).max(120.0));
    let panel_h = PAD * 2.0 + rows.len() as f32 * ROW_H + (rows.len() as f32 - 1.0) * 4.0;

    let px = (sel_x + 4.0).clamp(4.0, (logical_w - panel_w - 4.0).max(4.0));
    let mut py = sel_y + sel_h + 6.0;
    if py + panel_h > logical_h - 4.0 {
        py = sel_y - 6.0 - panel_h;
    }
    py = py.clamp(4.0, (logical_h - panel_h - 4.0).max(4.0));

    let mut boxes = Vec::new();
    let mut y = py + PAD;
    for (row_i, row) in rows.iter().enumerate() {
        let row_gap = 2.0;
        let mut x = px + PAD;
        let mut last_group: Option<u8> = None;
        for (btn, w, label, swatch) in row {
            let group = match btn {
                Btn::Color(_) => 0,
                Btn::Width(_) => 1,
                Btn::FontSize(_) => 2,
                Btn::Bold | Btn::Italic => 3,
                _ => 4,
            };
            if row_i == 2 {
                if let Some(last) = last_group {
                    if last != group {
                        x += 4.0;
                    }
                }
                last_group = Some(group);
            }
            let active = match btn {
                Btn::Tool(t) => state.active_tool == Some(*t),
                Btn::Undo => false,
                Btn::Redo => false,
                Btn::Color(i) => state.style.color == PALETTE[*i],
                Btn::Width(i) => (state.style.stroke_width - STROKE_WIDTHS[*i]).abs() < 0.01,
                Btn::Opacity(i) => (state.style.opacity - OPACITIES[*i]).abs() < 0.01,
                Btn::FontSize(i) => (state.style.font_size - FONT_SIZES[*i]).abs() < 0.01,
                Btn::Bold => state.style.bold,
                Btn::Italic => state.style.italic,
                _ => false,
            };
            boxes.push(HitBox {
                x,
                y,
                w: *w,
                h: ROW_H,
                btn: btn.clone(),
                active,
                label: label.clone(),
                swatch: *swatch,
            });
            x += *w + row_gap;
        }
        y += ROW_H + 4.0;
    }

    let mut confirm_boxes = Vec::new();
    if state.confirm_history.is_some() {
        let cw = 300.0f32.min(logical_w - 16.0);
        let ch = 74.0f32;
        let cx = ((logical_w - cw) / 2.0).max(4.0);
        let cy = ((logical_h - ch) / 2.0).max(4.0);
        confirm_boxes.push(HitBox {
            x: cx,
            y: cy,
            w: cw,
            h: ch,
            btn: Btn::ConfirmHistory(false),
            active: false,
            label: "__panel__".to_string(),
            swatch: None,
        });
        confirm_boxes.push(HitBox {
            x: cx + 16.0,
            y: cy + 40.0,
            w: 120.0,
            h: 26.0,
            btn: Btn::ConfirmHistory(true),
            active: false,
            label: "放弃标注并切换".to_string(),
            swatch: None,
        });
        confirm_boxes.push(HitBox {
            x: cx + cw - 92.0,
            y: cy + 40.0,
            w: 76.0,
            h: 26.0,
            btn: Btn::ConfirmHistory(false),
            active: false,
            label: "取消".to_string(),
            swatch: None,
        });
    }

    Some(ToolbarLayout {
        monitor: owner,
        x: px,
        y: py,
        w: panel_w,
        h: panel_h,
        boxes,
        confirm_boxes,
    })
}

pub fn utf16_to_byte(s: &str, utf16_idx: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units >= utf16_idx {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    s.len()
}

pub fn byte_to_utf16(s: &str, byte_idx: usize) -> usize {
    s.char_indices()
        .take_while(|(i, _)| *i < byte_idx.min(s.len()))
        .map(|(_, c)| c.len_utf16())
        .sum()
}

pub fn text_replace(
    edit: &mut TextEdit,
    range_utf16: Option<Range<usize>>,
    new_text: &str,
    new_selected_range: Option<Range<usize>>,
) {
    let len_utf16 = edit.text.encode_utf16().count();
    let range = range_utf16.unwrap_or(len_utf16..len_utf16);
    let start = utf16_to_byte(&edit.text, range.start.min(len_utf16));
    let end = utf16_to_byte(&edit.text, range.end.min(len_utf16)).max(start);
    let mut updated = String::with_capacity(edit.text.len() + new_text.len());
    updated.push_str(&edit.text[..start]);
    updated.push_str(new_text);
    updated.push_str(&edit.text[end..]);
    edit.text = updated;
    edit.marked = new_selected_range.map(|r| {
        let base = byte_to_utf16(&edit.text, start);
        let inserted_utf16 = new_text.encode_utf16().count();
        let m_start = r.start.min(inserted_utf16);
        let m_end = r.end.min(inserted_utf16);
        base + m_start..base + m_end
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_helpers_handle_chinese_and_emoji() {
        let s = "a中😀b";
        // a=1, 中=1, 😀=2, b=1 -> 5 code units
        assert_eq!(s.encode_utf16().count(), 5);
        assert_eq!(utf16_to_byte(s, 0), 0);
        assert_eq!(utf16_to_byte(s, 1), 1);
        assert_eq!(utf16_to_byte(s, 2), 4);
        assert_eq!(utf16_to_byte(s, 4), 8);
        assert_eq!(utf16_to_byte(s, 5), 9);
        assert_eq!(byte_to_utf16(s, 4), 2);
        assert_eq!(byte_to_utf16(s, 9), 5);
    }

    #[test]
    fn text_replace_supports_ime_marked_then_commit() {
        let mut edit = TextEdit {
            anchor: (0.0, 0.0),
            scale: 1.0,
            text: String::new(),
            marked: None,
        };
        // 输入拼音预编辑 nihao
        text_replace(&mut edit, None, "nihao", Some(0..5));
        assert_eq!(edit.text, "nihao");
        assert_eq!(edit.marked, Some(0..5));
        // 替换为“你好”并提交
        text_replace(&mut edit, Some(0..5), "你好", None);
        assert_eq!(edit.text, "你好");
        assert_eq!(edit.marked, None);
        // 追加 emoji（代理对）
        text_replace(&mut edit, None, "😀", Some(0..2));
        assert_eq!(edit.text, "你好😀");
        assert_eq!(edit.marked, Some(2..4));
        text_replace(&mut edit, Some(2..4), "", None);
        assert_eq!(edit.text, "你好");
    }

    #[test]
    fn layout_flips_above_when_selection_near_bottom() {
        let frames = vec![MonitorFrame {
            index: 0,
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
            scale: 1.0,
            shm_id: String::new(),
            byte_len: 0,
        }];
        let mut state = ToolbarState::new(true);
        state.selection = Some(Rect {
            x: 100.0,
            y: 700.0,
            width: 200.0,
            height: 80.0,
        });
        let layout = layout(&state, &frames, 0).unwrap();
        assert!(layout.y + layout.h <= 700.0, "toolbar should flip above selection");
        assert!(layout.x >= 4.0 && layout.x + layout.w <= 996.0);
        // 点击区域内的按钮可命中
        let first = &layout.boxes[0];
        assert!(matches!(layout.hit(first.x + 1.0, first.y + 1.0), Some(Btn::Tool(Tool::Pen))));
    }

    #[test]
    fn undo_redo_moves_annotations() {
        let mut state = ToolbarState::new(true);
        let tiles: Vec<annotate::SourceTile> = Vec::new();
        let mut a = Annotation::new(Tool::Line, (0.0, 0.0), &state.style);
        a.end = (10.0, 10.0);
        state.add_annotation(a, &tiles);
        assert_eq!(state.annotations.len(), 1);
        assert!(state.undo());
        assert_eq!(state.annotations.len(), 0);
        assert_eq!(state.undone.len(), 1);
        assert!(state.redo());
        assert_eq!(state.annotations.len(), 1);
        assert_eq!(state.undone.len(), 0);
    }
}
