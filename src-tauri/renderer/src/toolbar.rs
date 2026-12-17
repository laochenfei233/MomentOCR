use crate::annotate::{
    self, Annotation, Layer, Style, TextEngine, Tool, FONT_SIZES, OPACITIES, PALETTE,
    STROKE_WIDTHS,
};
use overlay_proto::{FrameShm, MonitorFrame, Rect, SharedImage};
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

pub use crate::text_edit::TextEdit;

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
    Swatch,
    StyleBtn,
    Undo,
    Redo,
    Save,
    Copy,
    Pin,
    LongScreenshot,
    Ocr,
    Cancel,
    Color(usize),
    Width(usize),
    FontSize(usize),
    Bold,
    Italic,
    Family(usize),
    ConfirmHistory(bool),
}

#[derive(Clone)]
pub struct HitBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub btn: Btn,
    pub active: bool,
    pub disabled: bool,
    pub label: String,
    pub icon: Option<&'static str>,
    pub primary: bool,
    pub swatch: Option<[u8; 3]>,
    pub circle: bool,
    pub dot: Option<f32>,
}

pub struct ToolbarLayout {
    pub monitor: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub boxes: Vec<HitBox>,
    pub popover_boxes: Vec<HitBox>,
    pub popover_rects: Vec<(f32, f32, f32, f32)>,
    pub decor_labels: Vec<(f32, f32, String)>,
    pub confirm_boxes: Vec<HitBox>,
}

impl ToolbarLayout {
    pub fn hit(&self, lx: f32, ly: f32) -> Option<Btn> {
        let hit_box = |b: &HitBox| {
            !b.disabled
                && b.label != "__panel__"
                && lx >= b.x
                && ly >= b.y
                && lx <= b.x + b.w
                && ly <= b.y + b.h
        };
        for b in &self.popover_boxes {
            if hit_box(b) {
                return Some(b.btn.clone());
            }
        }
        for b in &self.confirm_boxes {
            if hit_box(b) {
                return Some(b.btn.clone());
            }
        }
        for b in &self.boxes {
            if hit_box(b) {
                return Some(b.btn.clone());
            }
        }
        None
    }

    /// 指针是否落在工具栏/浮层/确认面板内（含空白处），用于吞掉穿透点击
    pub fn panel_contains(&self, lx: f32, ly: f32) -> bool {
        let in_rect = |x: f32, y: f32, w: f32, h: f32| {
            lx >= x && ly >= y && lx <= x + w && ly <= y + h
        };
        if in_rect(self.x, self.y, self.w, self.h) {
            return true;
        }
        for (x, y, w, h) in &self.popover_rects {
            if in_rect(*x, *y, *w, *h) {
                return true;
            }
        }
        self.confirm_boxes.iter().any(|b| {
            b.label == "__panel__" && in_rect(b.x, b.y, b.w, b.h)
        })
    }
}

#[derive(Clone)]
pub enum HistoryOp {
    Add { index: usize, annotation: Annotation },
    Delete { index: usize, annotation: Annotation },
    Replace { index: usize, before: Annotation, after: Annotation },
}

/// 旋转按钮拖拽状态：点击不拖动时旋转 90°，拖动时按指针角度任意旋转
#[derive(Clone)]
pub struct TextRotateDrag {
    pub idx: Option<usize>,
    /// 文本框中心（物理坐标）
    pub center: (f64, f64),
    pub start_angle: f64,
    pub start_rotation: f64,
    pub start_pointer: (f64, f64),
    pub moved: bool,
    pub before: Option<Annotation>,
}

/// 编辑中文字内部按下：未移动则放光标，移动超过阈值则拖动整段文字
#[derive(Clone)]
pub struct TextEditDrag {
    pub start_pointer: (f64, f64),
    pub start_anchor: (f64, f64),
    /// 按下点相对文字锚点的逻辑坐标（用于抬起时放置光标）
    pub local: (f32, f32),
    pub extend: bool,
    pub moved: bool,
}

/// 编辑中文字框或已选中文字标注的角点缩放状态
#[derive(Clone)]
pub struct TextBoxDrag {
    /// Some(idx) 表示缩放已提交的标注；None 表示缩放当前正在编辑的文字
    pub idx: Option<usize>,
    /// 0=左上 1=右上 2=左下 3=右下
    pub corner: usize,
    /// 固定对角点的物理坐标（全局坐标或贴图原图像素坐标）
    pub fixed: (f64, f64),
    pub start_diag: f64,
    /// 起始字号（编辑中为逻辑字号，已提交标注为物理字号）
    pub start_font: f32,
    pub min_font: f32,
    pub max_font: f32,
    /// 编辑中文字：逻辑像素到物理像素的换算系数
    pub edit_scale: f32,
    /// 已提交标注的缩放前快照，抬起时记一条历史
    pub before: Option<Annotation>,
}

pub struct ToolbarState {
    pub enabled: bool,
    pub selection: Option<Rect>,
    pub active_tool: Option<Tool>,
    pub style: Style,
    pub annotations: Vec<Item>,
    pub undo_ops: Vec<HistoryOp>,
    pub undone: Vec<HistoryOp>,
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
    pub text_box_drag: Option<TextBoxDrag>,
    pub text_rotate_drag: Option<TextRotateDrag>,
    pub edit_drag: Option<TextEditDrag>,
    pub sel_drag: Option<SelDrag>,
    pub annot_drag: Option<(usize, (f64, f64))>,
    pub action_pending: bool,
    pub pending_shms: Vec<FrameShm>,
    pub engine: TextEngine,
    pub last_click_ms: u64,
    pub last_click_pos: Option<(f64, f64)>,
    pub show_color_picker: bool,
    pub show_style_panel: bool,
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
            undo_ops: Vec::new(),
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
            text_box_drag: None,
            text_rotate_drag: None,
            edit_drag: None,
            sel_drag: None,
            annot_drag: None,
            action_pending: false,
            pending_shms: Vec::new(),
            engine: TextEngine::new(),
            last_click_ms: 0,
            last_click_pos: None,
            show_color_picker: false,
            show_style_panel: false,
        }
    }

    pub fn is_history(&self) -> bool {
        self.history.is_some()
    }

    pub fn reset_history(&mut self) {
        self.undo_ops.clear();
        self.undone.clear();
    }

    pub fn reset_frame_state(&mut self) {
        self.selection = None;
        self.annotations.clear();
        self.reset_history();
        self.draft = None;
        self.selected = None;
        self.text_edit = None;
        self.text_box_drag = None;
        self.text_rotate_drag = None;
        self.edit_drag = None;
        self.picking = false;
        self.sel_drag = None;
        self.annot_drag = None;
        self.confirm_history = None;
        self.action_pending = false;
        self.show_color_picker = false;
        self.show_style_panel = false;
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, now_ms: u64) {
        self.toast = Some((msg.into(), now_ms));
    }

    pub fn add_annotation(&mut self, a: Annotation, tiles: &[annotate::SourceTile]) {
        self.undone.clear();
        let index = self.annotations.len();
        self.annotations.push(Item {
            annotation: a.clone(),
            layer: None,
            image: None,
        });
        self.refresh_item(index, tiles);
        self.undo_ops.push(HistoryOp::Add { index, annotation: a });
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

    pub fn undo(&mut self, tiles: &[annotate::SourceTile]) -> bool {
        let Some(op) = self.undo_ops.pop() else {
            return false;
        };
        match &op {
            HistoryOp::Add { index, .. } => {
                if self.annotations.is_empty() {
                    self.undo_ops.push(op);
                    return false;
                }
                let idx = (*index).min(self.annotations.len() - 1);
                self.annotations.remove(idx);
                self.selected = None;
            }
            HistoryOp::Delete { index, annotation } => {
                let idx = (*index).min(self.annotations.len());
                self.annotations.insert(
                    idx,
                    Item { annotation: annotation.clone(), layer: None, image: None },
                );
                self.refresh_item(idx, tiles);
                self.selected = Some(idx);
            }
            HistoryOp::Replace { index, before, .. } => {
                if *index < self.annotations.len() {
                    self.annotations[*index].annotation = before.clone();
                    self.refresh_item(*index, tiles);
                }
            }
        }
        self.undone.push(op);
        true
    }

    pub fn redo(&mut self, tiles: &[annotate::SourceTile]) -> bool {
        let Some(op) = self.undone.pop() else {
            return false;
        };
        match &op {
            HistoryOp::Add { index, annotation } => {
                let idx = (*index).min(self.annotations.len());
                self.annotations.insert(
                    idx,
                    Item { annotation: annotation.clone(), layer: None, image: None },
                );
                self.refresh_item(idx, tiles);
            }
            HistoryOp::Delete { index, .. } => {
                if *index < self.annotations.len() {
                    self.annotations.remove(*index);
                    self.selected = None;
                }
            }
            HistoryOp::Replace { index, after, .. } => {
                if *index < self.annotations.len() {
                    self.annotations[*index].annotation = after.clone();
                    self.refresh_item(*index, tiles);
                }
            }
        }
        self.undo_ops.push(op);
        true
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(idx) = self.selected.take() else {
            return false;
        };
        self.remove_annotation_at(idx)
    }

    fn remove_annotation_at(&mut self, idx: usize) -> bool {
        if idx >= self.annotations.len() {
            return false;
        }
        let item = self.annotations.remove(idx);
        self.undone.clear();
        self.undo_ops.push(HistoryOp::Delete { index: idx, annotation: item.annotation });
        if self.selected == Some(idx) {
            self.selected = None;
        }
        true
    }

    pub fn replace_annotation(&mut self, idx: usize, a: Annotation, tiles: &[annotate::SourceTile]) {
        if idx >= self.annotations.len() {
            return;
        }
        let before = self.annotations[idx].annotation.clone();
        self.annotations[idx].annotation = a.clone();
        self.undone.clear();
        self.undo_ops.push(HistoryOp::Replace { index: idx, before, after: a });
        self.refresh_item(idx, tiles);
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

    pub fn begin_text_edit(&mut self, anchor: (f64, f64), scale: f32) {
        self.text_box_drag = None;
        self.text_rotate_drag = None;
        self.edit_drag = None;
        self.text_edit = Some(TextEdit::new(anchor, scale, self.style, None));
    }

    pub fn is_double_click(&mut self, p: (f64, f64), now: u64) -> bool {
        let double = now.saturating_sub(self.last_click_ms) < 400
            && self
                .last_click_pos
                .map(|lp| (lp.0 - p.0).hypot(lp.1 - p.1) < 8.0)
                .unwrap_or(false);
        self.last_click_ms = now;
        self.last_click_pos = Some(p);
        double
    }

    /// 双击已有文字标注：保留原样式与位置进入重编辑
    pub fn begin_text_reedit(&mut self, idx: usize, scale: f32) -> bool {
        let Some(item) = self.annotations.get(idx) else {
            return false;
        };
        let a = &item.annotation;
        if a.tool != Tool::Text {
            return false;
        }
        let s = scale.max(0.01);
        let mut logical = self.style;
        logical.color = a.color;
        logical.stroke_width = a.stroke_width / s;
        logical.opacity = a.opacity;
        logical.font_size = a.font_size / s;
        logical.font_family = a.font_family;
        logical.bold = a.bold;
        logical.italic = a.italic;
        self.text_box_drag = None;
        self.text_rotate_drag = None;
        self.edit_drag = None;
        let mut te = TextEdit::from_existing(
            a.start,
            scale,
            logical,
            Some(idx),
            a.text.clone(),
        );
        te.rotation = a.rotation;
        te.flip_h = a.flip_h;
        te.flip_v = a.flip_v;
        self.text_edit = Some(te);
        self.selected = None;
        true
    }

    pub fn cancel_text_edit(&mut self) {
        self.text_edit = None;
        self.text_box_drag = None;
        self.text_rotate_drag = None;
        self.edit_drag = None;
    }

    /// 按新字号重排文字标注，固定对角点不动
    pub fn resize_text_annotation(
        &mut self,
        idx: usize,
        corner: usize,
        fixed: (f64, f64),
        font: f32,
        tiles: &[annotate::SourceTile],
    ) -> bool {
        if idx >= self.annotations.len() {
            return false;
        }
        let (w, h, rotation) = {
            let a = &self.annotations[idx].annotation;
            if a.tool != Tool::Text {
                return false;
            }
            let (w, h) = self.engine.measure(&a.text, font, a.font_family, a.bold, a.italic);
            (w.max(1.0), h.max(1.0), a.rotation)
        };
        let anchor =
            crate::text_edit::text_box_resize_anchor(fixed, corner, (w, h), rotation);
        let a = &mut self.annotations[idx].annotation;
        a.font_size = font;
        a.start = anchor;
        a.end = anchor;
        self.refresh_item(idx, tiles);
        true
    }

    /// 按角度设置文字标注旋转（绕文本框中心）
    pub fn rotate_text_annotation(
        &mut self,
        idx: usize,
        rotation: f64,
        tiles: &[annotate::SourceTile],
    ) -> bool {
        if idx >= self.annotations.len() || self.annotations[idx].annotation.tool != Tool::Text {
            return false;
        }
        self.annotations[idx].annotation.rotation = rotation.rem_euclid(360.0);
        self.refresh_item(idx, tiles);
        true
    }

    pub fn rotate_text_edit(&mut self, rotation: f64) {
        if let Some(edit) = self.text_edit.as_mut() {
            edit.rotation = rotation.rem_euclid(360.0);
        }
    }

    /// 镜像翻转已提交文字标注，并立即记一条可撤销历史
    pub fn toggle_text_flip(
        &mut self,
        idx: usize,
        horizontal: bool,
        tiles: &[annotate::SourceTile],
    ) -> bool {
        if idx >= self.annotations.len() || self.annotations[idx].annotation.tool != Tool::Text {
            return false;
        }
        let before = self.annotations[idx].annotation.clone();
        {
            let a = &mut self.annotations[idx].annotation;
            if horizontal {
                a.flip_h = !a.flip_h;
            } else {
                a.flip_v = !a.flip_v;
            }
        }
        self.refresh_item(idx, tiles);
        let after = self.annotations[idx].annotation.clone();
        self.undone.clear();
        self.undo_ops.push(HistoryOp::Replace {
            index: idx,
            before,
            after,
        });
        true
    }

    pub fn toggle_text_edit_flip(&mut self, horizontal: bool) {
        if let Some(edit) = self.text_edit.as_mut() {
            if horizontal {
                edit.flip_h = !edit.flip_h;
            } else {
                edit.flip_v = !edit.flip_v;
            }
        }
    }

    /// 拖拽结束后把本次缩放/旋转/翻转记成一条可撤销历史
    pub fn commit_text_resize_history(&mut self, idx: usize, before: Annotation) {
        if idx >= self.annotations.len() {
            return;
        }
        let after = self.annotations[idx].annotation.clone();
        let changed = (after.font_size - before.font_size).abs() > 1e-6
            || after.start != before.start
            || (after.rotation - before.rotation).abs() > 1e-6
            || after.flip_h != before.flip_h
            || after.flip_v != before.flip_v;
        if !changed {
            return;
        }
        self.undone.clear();
        self.undo_ops.push(HistoryOp::Replace {
            index: idx,
            before,
            after,
        });
    }

    /// 按拖拽状态更新编辑中的文字框；
    /// returns true 表示本次确实改动了字号/锚点。
    pub fn drag_text_edit_box(
        &mut self,
        corner: usize,
        fixed: (f64, f64),
        start_diag: f64,
        start_font: f32,
        min_font: f32,
        max_font: f32,
        edit_scale: f32,
        pointer: (f64, f64),
    ) -> bool {
        let ratio = crate::text_edit::text_box_scale(fixed, pointer, start_diag) as f32;
        let font = (start_font * ratio).clamp(min_font, max_font);
        let ToolbarState { text_edit, engine, .. } = self;
        let Some(edit) = text_edit.as_mut() else {
            return false;
        };
        let rotation = edit.rotation;
        let (lw, lh) = edit.measure_with_font(engine, font);
        let size_phys = (
            lw as f64 * edit_scale as f64,
            lh as f64 * edit_scale as f64,
        );
        let anchor =
            crate::text_edit::text_box_resize_anchor(fixed, corner, size_phys, rotation);
        edit.style.font_size = font;
        edit.anchor = anchor;
        true
    }

    pub fn finish_text_edit(&mut self, tiles: &[annotate::SourceTile]) -> bool {
        self.text_box_drag = None;
        self.text_rotate_drag = None;
        self.edit_drag = None;
        let Some(edit) = self.text_edit.take() else {
            return false;
        };
        let text = edit.commit_text();
        let existing = edit.edit_index.filter(|i| *i < self.annotations.len());
        if text.is_empty() {
            if let Some(idx) = existing {
                return self.remove_annotation_at(idx);
            }
            return false;
        }
        let mut physical = edit.style;
        physical.font_size *= edit.scale;
        physical.stroke_width *= edit.scale;
        let mut a = Annotation::new(Tool::Text, edit.anchor, &physical);
        a.text = text;
        a.end = edit.anchor;
        a.rotation = edit.rotation.rem_euclid(360.0);
        a.flip_h = edit.flip_h;
        a.flip_v = edit.flip_v;
        match existing {
            Some(idx) => self.replace_annotation(idx, a, tiles),
            None => self.add_annotation(a, tiles),
        }
        true
    }

    pub fn layers(&self) -> Vec<Layer> {
        let editing = self.text_edit.as_ref().and_then(|e| e.edit_index);
        self.annotations
            .iter()
            .enumerate()
            .filter(|(idx, _)| editing != Some(*idx))
            .filter_map(|(_, item)| item.layer.clone())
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

/// 计算工具栏在指定显示器窗口内的逻辑像素布局（对齐旧版浅色玻璃单行工具栏 + 浮层）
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
    let sel_w = sel.width as f32 / scale;
    let sel_h = sel.height as f32 / scale;

    let btn = 30.0f32;
    let gap = 2.0f32;
    let pad = 5.0f32;
    let sep_w = 11.0f32;
    // (kind marker: 0=item width, 1=separator)
    let plan: Vec<(bool, f32)> = vec![
        (true, btn), (true, btn), (true, btn), (true, btn), (true, btn),
        (true, btn), (true, btn), (true, btn), (true, btn),
        (false, sep_w),
        (true, btn), (true, btn),
        (false, sep_w),
        (true, btn), (true, btn),
        (false, sep_w),
        (true, btn), (true, btn), (true, btn), (true, btn),
        (true, 64.0), (true, btn),
    ];
    let bar_w = plan.iter().map(|(_, w)| *w).sum::<f32>()
        + gap * (plan.len().saturating_sub(1) as f32)
        + pad * 2.0;
    let bar_h = btn + pad * 2.0;
    let bar_x = (sel_x + sel_w / 2.0 - bar_w / 2.0)
        .clamp(4.0, (logical_w - bar_w - 4.0).max(4.0));
    let mut bar_y = sel_y + sel_h + 8.0;
    if bar_y + bar_h > logical_h - 4.0 {
        bar_y = sel_y - 8.0 - bar_h;
    }
    let bar_y = bar_y.clamp(4.0, (logical_h - bar_h - 4.0).max(4.0));

    let mut boxes = Vec::new();
    let mut x = bar_x + pad;
    let y = bar_y + pad;
    let mut swatch_x = bar_x;
    let mut style_x = bar_x;
    let mut push = |boxes: &mut Vec<HitBox>,
                    x: &mut f32,
                    w: f32,
                    btn_kind: Btn,
                    active: bool,
                    disabled: bool,
                    label: &str,
                    icon: Option<&'static str>,
                    primary: bool,
                    swatch: Option<[u8; 3]>,
                    circle: bool,
                    dot: Option<f32>| {
        boxes.push(HitBox {
            x: *x,
            y,
            w,
            h: btn,
            btn: btn_kind,
            active,
            disabled,
            label: label.to_string(),
            icon,
            primary,
            swatch,
            circle,
            dot,
        });
        *x += w + gap;
    };
    for (i, (is_item, w)) in plan.iter().enumerate() {
        if !*is_item {
            x += *w + gap;
            continue;
        }
        // 按顺序映射为控件（与上方 plan 一一对应）
        let idx = i;
        let count_item = |upto: usize| plan[..upto].iter().filter(|(it, _)| *it).count();
        match count_item(idx) {
            0..=8 => {
                let tool = Tool::ALL[count_item(idx)];
                push(
                    &mut boxes,
                    &mut x,
                    *w,
                    Btn::Tool(tool),
                    state.active_tool == Some(tool),
                    false,
                    "",
                    Some(crate::icons::tool_icon_name(tool)),
                    false,
                    None,
                    false,
                    None,
                );
            }
            9 => {
                swatch_x = x;
                push(
                    &mut boxes,
                    &mut x,
                    *w,
                    Btn::Swatch,
                    false,
                    false,
                    "",
                    None,
                    false,
                    Some(state.style.color),
                    true,
                    None,
                );
            }
            10 => {
                style_x = x;
                push(
                    &mut boxes,
                    &mut x,
                    *w,
                    Btn::StyleBtn,
                    state.show_style_panel,
                    false,
                    "",
                    Some("style"),
                    false,
                    None,
                    false,
                    None,
                );
            }
            11 => push(&mut boxes, &mut x, *w, Btn::Undo, false, state.annotations.is_empty(), "", Some("undo"), false, None, false, None),
            12 => push(&mut boxes, &mut x, *w, Btn::Redo, false, state.undone.is_empty(), "", Some("redo"), false, None, false, None),
            13 => push(&mut boxes, &mut x, *w, Btn::Save, false, false, "", Some("save"), false, None, false, None),
            14 => push(&mut boxes, &mut x, *w, Btn::Copy, false, false, "", Some("copy"), false, None, false, None),
            15 => push(&mut boxes, &mut x, *w, Btn::Pin, false, false, "", Some("pin"), false, None, false, None),
            16 => push(&mut boxes, &mut x, *w, Btn::LongScreenshot, false, false, "", Some("long_screenshot"), false, None, false, None),
            17 => push(&mut boxes, &mut x, *w, Btn::Ocr, false, false, "识别", Some("scan_text"), true, None, false, None),
            _ => push(&mut boxes, &mut x, *w, Btn::Cancel, false, false, "", Some("x"), false, None, false, None),
        }
    }

    let mut popover_boxes = Vec::new();
    let mut popover_rects = Vec::new();
    let mut decor_labels = Vec::new();
    if state.show_color_picker {
        let pw = 154.0f32;
        let ph = 67.0f32;
        let px0 = (swatch_x - 8.0).clamp(4.0, (logical_w - pw - 4.0).max(4.0));
        let mut py0 = bar_y + bar_h + 10.0;
        if py0 + ph > logical_h - 4.0 {
            py0 = bar_y - 10.0 - ph;
        }
        let py0 = py0.clamp(4.0, (logical_h - ph - 4.0).max(4.0));
        popover_rects.push((px0, py0, pw, ph));
        for (i, c) in PALETTE.iter().enumerate() {
            let col = (i % 5) as f32;
            let row = (i / 5) as f32;
            popover_boxes.push(HitBox {
                x: px0 + 8.0 + col * 29.0,
                y: py0 + 8.0 + row * 29.0,
                w: 22.0,
                h: 22.0,
                btn: Btn::Color(i),
                active: state.style.color == *c,
                disabled: false,
                label: String::new(),
                icon: None,
                primary: false,
                swatch: Some(*c),
                circle: true,
                dot: None,
            });
        }
    }
    if state.show_style_panel {
        let pw = 252.0f32;
        let ph = 108.0f32;
        let px0 = (style_x - 10.0).clamp(4.0, (logical_w - pw - 4.0).max(4.0));
        let mut py0 = bar_y + bar_h + 10.0;
        if py0 + ph > logical_h - 4.0 {
            py0 = bar_y - 10.0 - ph;
        }
        let py0 = py0.clamp(4.0, (logical_h - ph - 4.0).max(4.0));
        popover_rects.push((px0, py0, pw, ph));
        decor_labels.push((px0 + 10.0, py0 + 14.0, "线宽".to_string()));
        decor_labels.push((px0 + 10.0, py0 + 46.0, "字号".to_string()));
        decor_labels.push((px0 + 10.0, py0 + 78.0, "字形".to_string()));
        for (i, w) in STROKE_WIDTHS.iter().enumerate() {
            popover_boxes.push(HitBox {
                x: px0 + 48.0 + i as f32 * 30.0,
                y: py0 + 10.0,
                w: 26.0,
                h: 24.0,
                btn: Btn::Width(i),
                active: (state.style.stroke_width - *w).abs() < 0.01,
                disabled: false,
                label: String::new(),
                icon: None,
                primary: false,
                swatch: None,
                circle: false,
                dot: Some(3.0 + *w * 0.8),
            });
        }
        decor_labels.push((
            px0 + 200.0,
            py0 + 14.0,
            format!("{:.0}px", state.style.stroke_width),
        ));
        for (i, fs) in FONT_SIZES.iter().enumerate().take(3) {
            popover_boxes.push(HitBox {
                x: px0 + 48.0 + i as f32 * 32.0,
                y: py0 + 42.0,
                w: 30.0,
                h: 24.0,
                btn: Btn::FontSize(i),
                active: (state.style.font_size - *fs).abs() < 0.01,
                disabled: false,
                label: format!("{fs:.0}"),
                icon: None,
                primary: false,
                swatch: None,
                circle: false,
                dot: None,
            });
        }
        popover_boxes.push(HitBox {
            x: px0 + 48.0,
            y: py0 + 74.0,
            w: 26.0,
            h: 24.0,
            btn: Btn::Bold,
            active: state.style.bold,
            disabled: false,
            label: "B".to_string(),
            icon: None,
            primary: false,
            swatch: None,
            circle: false,
            dot: None,
        });
        popover_boxes.push(HitBox {
            x: px0 + 76.0,
            y: py0 + 74.0,
            w: 26.0,
            h: 24.0,
            btn: Btn::Italic,
            active: state.style.italic,
            disabled: false,
            label: "I".to_string(),
            icon: None,
            primary: false,
            swatch: None,
            circle: false,
            dot: None,
        });
        for (i, label) in ["黑", "宋", "等"].iter().enumerate() {
            let active = matches!(
                (i, state.style.font_family),
                (0, annotate::FontFamily::Sans)
                    | (1, annotate::FontFamily::Serif)
                    | (2, annotate::FontFamily::Mono)
            );
            popover_boxes.push(HitBox {
                x: px0 + 112.0 + i as f32 * 30.0,
                y: py0 + 74.0,
                w: 26.0,
                h: 24.0,
                btn: Btn::Family(i),
                active,
                disabled: false,
                label: label.to_string(),
                icon: None,
                primary: false,
                swatch: None,
                circle: false,
                dot: None,
            });
        }
    }

    let mut confirm_boxes = Vec::new();
    if state.confirm_history.is_some() {
        let cw = 300.0f32.min(logical_w - 16.0);
        let ch = 74.0f32;
        let cx = ((logical_w - cw) / 2.0).max(4.0);
        let cy = ((logical_h - ch) / 2.0).max(4.0);
        let mk = |x: f32, y: f32, w: f32, h: f32, btn: Btn, label: &str| HitBox {
            x, y, w, h, btn, active: false, disabled: false,
            label: label.to_string(), icon: None, primary: false,
            swatch: None, circle: false, dot: None,
        };
        confirm_boxes.push(mk(cx, cy, cw, ch, Btn::ConfirmHistory(false), "__panel__"));
        confirm_boxes.push(mk(cx + 16.0, cy + 40.0, 120.0, 26.0, Btn::ConfirmHistory(true), "放弃标注并切换"));
        confirm_boxes.push(mk(cx + cw - 92.0, cy + 40.0, 76.0, 26.0, Btn::ConfirmHistory(false), "取消"));
    }

    Some(ToolbarLayout {
        monitor: owner,
        x: bar_x,
        y: bar_y,
        w: bar_w,
        h: bar_h,
        boxes,
        popover_boxes,
        popover_rects,
        decor_labels,
        confirm_boxes,
    })
}

pub use crate::text_edit::{text_replace, utf16_to_byte};

/// 绘制旋转文字控制框（蓝色边框 + 四角方形手柄 + 旋转按钮连杆）
pub fn paint_text_frame(
    window: &mut gpui::Window,
    origin: gpui::Point<gpui::Pixels>,
    frame: &crate::text_edit::TextBoxFrame,
) {
    use gpui::{fill, outline, point, px, rgb, size, BorderStyle, Bounds, PathBuilder};
    let border = rgb(0x007AFF);
    let to_pt = |p: (f64, f64)| {
        point(
            origin.x + px(p.0 as f32),
            origin.y + px(p.1 as f32),
        )
    };
    let mut pb = PathBuilder::stroke(px(1.5));
    let order = [0usize, 1, 3, 2];
    pb.move_to(to_pt(frame.corners[order[0]]));
    for idx in &order[1..] {
        pb.line_to(to_pt(frame.corners[*idx]));
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, border);
    }
    let mut stem = PathBuilder::stroke(px(1.2));
    stem.move_to(to_pt(frame.top_mid));
    stem.line_to(to_pt(frame.knob));
    if let Ok(path) = stem.build() {
        window.paint_path(path, border);
    }
    let hs = 8.0f32;
    for c in frame.corners {
        let b = Bounds {
            origin: point(
                origin.x + px(c.0 as f32 - hs / 2.0),
                origin.y + px(c.1 as f32 - hs / 2.0),
            ),
            size: size(px(hs), px(hs)),
        };
        window.paint_quad(fill(b, rgb(0xFFFFFF)));
        window.paint_quad(outline(b, border, BorderStyle::Solid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(state.undo(&tiles));
        assert_eq!(state.annotations.len(), 0);
        assert_eq!(state.undone.len(), 1);
        assert!(state.redo(&tiles));
        assert_eq!(state.annotations.len(), 1);
        assert_eq!(state.undone.len(), 0);
    }

    #[test]
    fn text_reedit_preserves_style_position_and_one_history_step() {
        let mut state = ToolbarState::new(true);
        let tiles: Vec<annotate::SourceTile> = Vec::new();
        let mut st = Style::default();
        st.color = [0x00, 0x7A, 0xFF];
        st.font_size = 24.0;
        st.bold = true;
        state.style = st;
        state.begin_text_edit((10.0, 20.0), 2.0);
        state.text_edit.as_mut().unwrap().replace(None, "第一版", None);
        assert!(state.finish_text_edit(&tiles));
        assert_eq!(state.annotations.len(), 1);
        assert_eq!(state.annotations[0].annotation.font_size, 48.0);
        // 工具栏样式改了也不影响重编辑对象
        state.style.font_size = 16.0;
        state.style.color = [0, 0, 0];
        assert!(state.begin_text_reedit(0, 2.0));
        {
            let edit = state.text_edit.as_mut().unwrap();
            assert_eq!(edit.style.font_size, 24.0);
            assert_eq!(edit.style.color, [0x00, 0x7A, 0xFF]);
            assert_eq!(edit.text, "第一版");
            edit.select_all();
            edit.replace(None, "第二版", None);
        }
        // 编辑中旧对象不参与合图
        assert!(state.layers().is_empty());
        assert!(state.finish_text_edit(&tiles));
        assert_eq!(state.annotations.len(), 1);
        assert_eq!(state.annotations[0].annotation.text, "第二版");
        assert_eq!(state.annotations[0].annotation.font_size, 48.0);
        assert_eq!(state.annotations[0].annotation.start, (10.0, 20.0));
        // 撤销回到第一版，重做回到第二版
        assert!(state.undo(&tiles));
        assert_eq!(state.annotations[0].annotation.text, "第一版");
        assert!(state.redo(&tiles));
        assert_eq!(state.annotations[0].annotation.text, "第二版");
    }

    #[test]
    fn clearing_reedited_text_deletes_with_undo() {
        let mut state = ToolbarState::new(true);
        let tiles: Vec<annotate::SourceTile> = Vec::new();
        state.begin_text_edit((1.0, 2.0), 1.0);
        state.text_edit.as_mut().unwrap().replace(None, "文字", None);
        assert!(state.finish_text_edit(&tiles));
        assert!(state.begin_text_reedit(0, 1.0));
        state.text_edit.as_mut().unwrap().replace(Some(0..2), "", None);
        assert!(state.finish_text_edit(&tiles));
        assert!(state.annotations.is_empty());
        assert!(state.undo(&tiles));
        assert_eq!(state.annotations.len(), 1);
        assert_eq!(state.annotations[0].annotation.text, "文字");
    }

    #[test]
    fn text_annotation_resize_scales_font_keeps_fixed_corner_and_undoes() {
        let mut state = ToolbarState::new(true);
        let tiles: Vec<annotate::SourceTile> = Vec::new();
        state.begin_text_edit((100.0, 100.0), 2.0);
        state.text_edit.as_mut().unwrap().replace(None, "测试", None);
        assert!(state.finish_text_edit(&tiles));
        let before = state.annotations[0].annotation.clone();
        let (_, _, w0, h0) = before.bounds(&mut state.engine);
        // 拖右下角（固定左上）：锚点不变，字号翻倍
        assert!(state.resize_text_annotation(
            0,
            3,
            before.start,
            before.font_size * 2.0,
            &tiles
        ));
        let after = state.annotations[0].annotation.clone();
        assert_eq!(after.font_size, before.font_size * 2.0);
        assert_eq!(after.start, before.start);
        let (_, _, w1, h1) = after.bounds(&mut state.engine);
        assert!(w1 > w0 && h1 > h0);
        state.commit_text_resize_history(0, before.clone());
        assert!(state.undo(&tiles));
        assert!((state.annotations[0].annotation.font_size - before.font_size).abs() < 1e-6);
        assert_eq!(state.annotations[0].annotation.start, before.start);
        assert!(state.redo(&tiles));
        assert!((state.annotations[0].annotation.font_size - before.font_size * 2.0).abs() < 1e-6);
        // 拖左上角（固定右下）：右下角保持不动
        let cur = state.annotations[0].annotation.clone();
        let fixed = crate::text_edit::text_box_fixed_corner(
            cur.start,
            (
                cur.bounds(&mut state.engine).2,
                cur.bounds(&mut state.engine).3,
            ),
            0,
        );
        assert!(state.resize_text_annotation(0, 0, fixed, cur.font_size * 0.5, &tiles));
        let shrunk = &state.annotations[0].annotation;
        let (sx, sy, sw, sh) = shrunk.bounds(&mut state.engine);
        assert!((sx + sw - fixed.0).abs() < 1.5, "右下 x 应保持");
        assert!((sy + sh - fixed.1).abs() < 1.5, "右下 y 应保持");
    }

    #[test]
    fn drag_edit_text_box_updates_font_and_anchor() {
        let mut state = ToolbarState::new(true);
        state.begin_text_edit((50.0, 60.0), 2.0);
        {
            let edit = state.text_edit.as_mut().unwrap();
            edit.replace(None, "abc", None);
        }
        let edit_scale = 2.0f32;
        let font0 = state.text_edit.as_ref().unwrap().style.font_size;
        let (w0, h0) = state
            .text_edit
            .as_ref()
            .unwrap()
            .text_size(&mut state.engine);
        let size_phys = (w0 as f64 * 2.0, h0 as f64 * 2.0);
        // 拖右下角固定左上，指针到固定点距离变为 sqrt(2) 倍 -> 具体倍率由 text_box_scale 计算
        let fixed = (50.0, 60.0);
        let diag = size_phys.0.hypot(size_phys.1);
        let pointer = (fixed.0 + size_phys.0 * 2.0, fixed.1 + size_phys.1 * 2.0);
        let ratio = crate::text_edit::text_box_scale(fixed, pointer, diag) as f32;
        assert!(state.drag_text_edit_box(3, fixed, diag, font0, 6.0, 400.0, edit_scale, pointer));
        let edit = state.text_edit.as_ref().unwrap();
        assert!((edit.style.font_size - (font0 * ratio)).abs() < 0.01);
        assert_eq!(edit.anchor, fixed);
    }

    #[test]
    fn rotate_and_flip_text_annotation_with_undo() {
        let mut state = ToolbarState::new(true);
        let tiles: Vec<annotate::SourceTile> = Vec::new();
        state.begin_text_edit((100.0, 100.0), 1.0);
        state.text_edit.as_mut().unwrap().replace(None, "A", None);
        assert!(state.finish_text_edit(&tiles));
        let before = state.annotations[0].annotation.clone();
        assert!(state.rotate_text_annotation(0, 90.0, &tiles));
        state.commit_text_resize_history(0, before.clone());
        assert!((state.annotations[0].annotation.rotation - 90.0).abs() < 1e-6);
        // 旋转后 bounds 为交换后的宽高
        let (w0, h0) = state.engine.measure(
            "A",
            before.font_size,
            before.font_family,
            before.bold,
            before.italic,
        );
        let (_, _, bw, bh) = state.annotations[0].annotation.bounds(&mut state.engine);
        assert!((bw - h0.ceil()).abs() < 1.5, "rotated width should follow original height: {bw} vs {h0}");
        assert!((bh - w0.ceil()).abs() < 1.5);
        assert!(state.undo(&tiles));
        assert!((state.annotations[0].annotation.rotation).abs() < 1e-6);
        assert!(state.redo(&tiles));
        assert!((state.annotations[0].annotation.rotation - 90.0).abs() < 1e-6);
        // 镜像翻转（不可撤销单步内部处理）
        assert!(state.toggle_text_flip(0, true, &tiles));
        assert!(state.annotations[0].annotation.flip_h);
        assert!(state.toggle_text_flip(0, false, &tiles));
        assert!(state.annotations[0].annotation.flip_v);
        assert!(state.undo(&tiles));
        assert!(!state.annotations[0].annotation.flip_v);
    }

    #[test]
    fn cancel_reedit_keeps_original() {
        let mut state = ToolbarState::new(true);
        let tiles: Vec<annotate::SourceTile> = Vec::new();
        state.begin_text_edit((1.0, 2.0), 1.0);
        state.text_edit.as_mut().unwrap().replace(None, "原文", None);
        assert!(state.finish_text_edit(&tiles));
        assert!(state.begin_text_reedit(0, 1.0));
        state.text_edit.as_mut().unwrap().replace(Some(0..2), "改", None);
        state.cancel_text_edit();
        assert_eq!(state.annotations.len(), 1);
        assert_eq!(state.annotations[0].annotation.text, "原文");
        assert_eq!(state.undo_ops.len(), 1);
    }
}
