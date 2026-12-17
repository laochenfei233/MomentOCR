use crate::annotate::{Style, TextEngine};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// 截图覆盖层与贴图窗口共用的文字编辑状态。
/// 所有编辑位置均为 UTF-16 索引（与平台输入法一致），访问字符串时再转换到字节下标。
#[derive(Clone, Debug)]
pub struct TextEdit {
    /// 文本左上角的图像物理像素坐标（覆盖层为全局坐标，贴图为原图像素坐标）
    pub anchor: (f64, f64),
    /// 图像物理像素 / 窗口逻辑像素
    pub scale: f32,
    /// 创建或重编辑时捕获的逻辑样式，编辑途中改工具栏样式不影响当前对象
    pub style: Style,
    pub text: String,
    /// 正在组词的 UTF-16 范围
    pub marked: Option<Range<usize>>,
    /// 光标（UTF-16）
    pub cursor: usize,
    /// 选区固定端（UTF-16）
    pub selection_anchor: usize,
    /// Some(idx) 表示重编辑已有文字标注
    pub edit_index: Option<usize>,
    /// 文字旋转角度（度，顺时针），编辑中实时应用到预览
    pub rotation: f64,
    pub flip_h: bool,
    pub flip_v: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

#[derive(Clone, Debug)]
struct Snapshot {
    text: String,
    cursor: usize,
    selection_anchor: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaretMove {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyMods {
    pub shift: bool,
    pub ctrl: bool,
    pub platform: bool,
    pub alt: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    Unhandled,
    Changed,
    Commit,
    Cancel,
    Copy(String),
    Cut(String),
}

impl TextEdit {
    pub fn new(anchor: (f64, f64), scale: f32, style: Style, edit_index: Option<usize>) -> Self {
        Self {
            anchor,
            scale,
            style,
            text: String::new(),
            marked: None,
            cursor: 0,
            selection_anchor: 0,
            edit_index,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn from_existing(
        anchor: (f64, f64),
        scale: f32,
        style: Style,
        edit_index: Option<usize>,
        text: String,
    ) -> Self {
        let len = text.encode_utf16().count();
        Self {
            anchor,
            scale,
            style,
            text,
            marked: None,
            cursor: len,
            selection_anchor: len,
            edit_index,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn utf16_len(&self) -> usize {
        self.text.encode_utf16().count()
    }

    pub fn selection(&self) -> Range<usize> {
        let a = self.cursor.min(self.utf16_len());
        let b = self.selection_anchor.min(self.utf16_len());
        a.min(b)..a.max(b)
    }

    /// 平台 UTF16Selection：范围与是否反向
    pub fn utf16_selection(&self) -> (Range<usize>, bool) {
        (self.selection(), self.cursor < self.selection_anchor)
    }

    pub fn text_for_range(&self, range: Range<usize>) -> String {
        let len = self.utf16_len();
        let s = utf16_to_byte(&self.text, range.start.min(len));
        let e = utf16_to_byte(&self.text, range.end.min(len)).max(s);
        self.text[s..e].to_string()
    }

    pub fn selected_text(&self) -> String {
        self.text_for_range(self.selection())
    }

    fn clamp_selection(&mut self) {
        let len = self.utf16_len();
        self.cursor = self.cursor.min(len);
        self.selection_anchor = self.selection_anchor.min(len);
    }

    fn push_undo(&mut self) {
        self.undo.push(Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        });
        self.redo.clear();
    }

    fn restore(&mut self, snap: Snapshot) {
        self.text = snap.text;
        self.cursor = snap.cursor;
        self.selection_anchor = snap.selection_anchor;
        self.marked = None;
        self.clamp_selection();
    }

    /// 平台文本替换入口：range 为 None 时替换当前选区。
    /// new_selected 为 Some 表示这是组词预编辑更新，None 表示提交。
    pub fn replace(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected: Option<Range<usize>>,
    ) {
        let composing = self.marked.is_some();
        if !composing {
            self.push_undo();
        }
        let len = self.utf16_len();
        let range = range.unwrap_or_else(|| self.selection());
        let start_u16 = range.start.min(len);
        let end_u16 = range.end.min(len).max(start_u16);
        let start_byte = utf16_to_byte(&self.text, start_u16);
        let end_byte = utf16_to_byte(&self.text, end_u16).max(start_byte);
        let mut updated = String::with_capacity(self.text.len() + new_text.len());
        updated.push_str(&self.text[..start_byte]);
        updated.push_str(new_text);
        updated.push_str(&self.text[end_byte..]);
        self.text = updated;
        let base = byte_to_utf16(&self.text, start_byte);
        let inserted = new_text.encode_utf16().count();
        match new_selected {
            Some(sel) => {
                let s = sel.start.min(inserted);
                let e = sel.end.clamp(s, inserted);
                // 标记范围是整段预编辑文本；选区只是其中一段（AppKit selectedRange 相对新文本）
                self.marked = Some(base..base + inserted);
                self.selection_anchor = base + s;
                self.cursor = base + e;
            }
            None => {
                self.marked = None;
                self.cursor = base + inserted;
                self.selection_anchor = self.cursor;
            }
        }
        self.clamp_selection();
    }

    /// 提交最终文字：去掉结尾换行（与旧实现一致）
    pub fn commit_text(&self) -> String {
        self.text.trim_end_matches('\n').to_string()
    }

    fn prev_grapheme(&self, at_utf16: usize) -> usize {
        let byte = utf16_to_byte(&self.text, at_utf16.min(self.utf16_len()));
        let start = self.text[..byte]
            .grapheme_indices(true)
            .last()
            .map(|(i, _)| i)
            .unwrap_or(0);
        byte_to_utf16(&self.text, start)
    }

    fn next_grapheme(&self, at_utf16: usize) -> usize {
        let byte = utf16_to_byte(&self.text, at_utf16.min(self.utf16_len()));
        let end = self.text[byte..]
            .graphemes(true)
            .next()
            .map(|g| byte + g.len())
            .unwrap_or(self.text.len());
        byte_to_utf16(&self.text, end)
    }

    pub fn delete_selection(&mut self) {
        if self.marked.is_some() {
            return;
        }
        let sel = self.selection();
        if sel.start != sel.end {
            self.replace(Some(sel), "", None);
        }
    }

    pub fn backspace(&mut self) {
        if self.marked.is_some() {
            return;
        }
        let sel = self.selection();
        if sel.start != sel.end {
            self.replace(Some(sel), "", None);
            return;
        }
        if sel.start == 0 {
            return;
        }
        let from = self.prev_grapheme(sel.start);
        self.replace(Some(from..sel.start), "", None);
    }

    pub fn delete_forward(&mut self) {
        if self.marked.is_some() {
            return;
        }
        let sel = self.selection();
        if sel.start != sel.end {
            self.replace(Some(sel), "", None);
            return;
        }
        if sel.start >= self.utf16_len() {
            return;
        }
        let to = self.next_grapheme(sel.start);
        self.replace(Some(sel.start..to), "", None);
    }

    pub fn select_all(&mut self) {
        if self.marked.is_some() {
            return;
        }
        self.selection_anchor = 0;
        self.cursor = self.utf16_len();
    }

    fn line_bounds(&self, at_utf16: usize) -> (usize, usize) {
        let byte = utf16_to_byte(&self.text, at_utf16.min(self.utf16_len()));
        let line_start = self.text[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = self.text[byte..]
            .find('\n')
            .map(|i| byte + i)
            .unwrap_or(self.text.len());
        (byte_to_utf16(&self.text, line_start), byte_to_utf16(&self.text, line_end))
    }

    fn move_vertical(&self, at: usize, up: bool) -> usize {
        let byte = utf16_to_byte(&self.text, at.min(self.utf16_len()));
        let line_idx = self.text[..byte].matches('\n').count();
        let lines: Vec<&str> = self.text.split('\n').collect();
        let (line_start, _) = self.line_bounds(at);
        let col = at.saturating_sub(line_start);
        let target = if up {
            if line_idx == 0 {
                return 0;
            }
            line_idx - 1
        } else {
            if line_idx + 1 >= lines.len() {
                return self.utf16_len();
            }
            line_idx + 1
        };
        let prefix_u16: usize = lines[..target]
            .iter()
            .map(|l| l.encode_utf16().count() + 1)
            .sum();
        let target_len = lines[target].encode_utf16().count();
        prefix_u16 + col.min(target_len)
    }

    pub fn move_cursor(&mut self, movement: CaretMove, extend: bool) {
        if self.marked.is_some() {
            return;
        }
        let len = self.utf16_len();
        let cursor = self.cursor.min(len);
        let sel = self.selection();
        let next = match movement {
            CaretMove::Left => {
                if !extend && sel.start != sel.end {
                    sel.start
                } else {
                    self.prev_grapheme(cursor)
                }
            }
            CaretMove::Right => {
                if !extend && sel.start != sel.end {
                    sel.end
                } else {
                    self.next_grapheme(cursor)
                }
            }
            CaretMove::Up => self.move_vertical(cursor, true),
            CaretMove::Down => self.move_vertical(cursor, false),
            CaretMove::Home => self.line_bounds(cursor).0,
            CaretMove::End => self.line_bounds(cursor).1,
        };
        self.cursor = next;
        if !extend {
            self.selection_anchor = next;
        }
        self.clamp_selection();
    }

    pub fn undo(&mut self) -> bool {
        if self.marked.is_some() {
            return false;
        }
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.redo.push(Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        });
        self.restore(prev);
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.marked.is_some() {
            return false;
        }
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        });
        self.restore(next);
        true
    }

    pub fn line_height(&self) -> f32 {
        (self.style.font_size * 1.25).max(self.style.font_size + 2.0)
    }

    fn measure(&self, engine: &mut TextEngine, s: &str) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        let st = self.style;
        engine
            .measure(s, st.font_size, st.font_family, st.bold, st.italic)
            .0 as f32
    }

    /// 整段文字的测量尺寸（逻辑像素）
    pub fn text_size(&self, engine: &mut TextEngine) -> (f32, f32) {
        self.measure_with_font(engine, self.style.font_size)
    }

    /// 按指定字号测量整段文字（逻辑像素），用于拖拽文字框时实时试算新尺寸
    pub fn measure_with_font(&self, engine: &mut TextEngine, font_size: f32) -> (f32, f32) {
        let line_height = (font_size * 1.25).max(font_size + 2.0);
        if self.text.is_empty() {
            return (0.0, line_height);
        }
        let st = self.style;
        let (w, h) = engine.measure(&self.text, font_size, st.font_family, st.bold, st.italic);
        (w as f32, h as f32)
    }

    /// 相对文本锚点的逻辑坐标 (x, y, w, h)，用于光标绘制与候选窗定位
    pub fn caret_rect_at(&self, engine: &mut TextEngine, at_utf16: usize) -> (f32, f32, f32, f32) {
        let at = at_utf16.min(self.utf16_len());
        let byte = utf16_to_byte(&self.text, at);
        let before = &self.text[..byte];
        let line_idx = before.matches('\n').count();
        let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prefix = &before[line_start..];
        // measure() 左右各含 1px 内边距，绘制原点在 x=1
        let x = (self.measure(engine, prefix) - 1.0).max(0.0);
        let y = line_idx as f32 * self.line_height();
        (x, y, 2.0, self.line_height())
    }

    pub fn range_rect(&self, engine: &mut TextEngine, range: Range<usize>) -> (f32, f32, f32, f32) {
        let (sx, sy, _, h) = self.caret_rect_at(engine, range.start);
        let (ex, ey, _, _) = self.caret_rect_at(engine, range.end.max(range.start));
        let w = if (ey - sy).abs() < 0.5 {
            (ex - sx).max(2.0)
        } else {
            2.0
        };
        (sx, sy, w, h)
    }

    /// 点击点（相对文本锚点的逻辑坐标）→ 最近的 UTF-16 光标位置
    pub fn point_to_utf16(&self, engine: &mut TextEngine, x: f32, y: f32) -> usize {
        let line_h = self.line_height();
        let line_count = self.text.split('\n').count().max(1);
        let line_idx = ((y.max(0.0) / line_h).floor() as usize).min(line_count - 1);
        let mut line_start_byte = 0usize;
        for (i, line) in self.text.split('\n').enumerate() {
            if i == line_idx {
                break;
            }
            line_start_byte += line.len() + 1;
        }
        let line = self
            .text
            .get(line_start_byte..)
            .and_then(|rest| rest.split('\n').next())
            .unwrap_or("");
        let mut best_byte = 0usize;
        for (b, g) in line.grapheme_indices(true) {
            let end = b + g.len();
            let start_w = if b == 0 {
                0.0
            } else {
                self.measure(engine, &line[..b]) - 1.0
            };
            let end_w = self.measure(engine, &line[..end]) - 1.0;
            if x >= (start_w + end_w) / 2.0 {
                best_byte = end;
            }
        }
        let clamped = best_byte.min(line.len());
        byte_to_utf16(&self.text, line_start_byte + clamped)
    }

    pub fn place_cursor_from_point(
        &mut self,
        engine: &mut TextEngine,
        x: f32,
        y: f32,
        extend: bool,
    ) {
        if self.marked.is_some() {
            return;
        }
        let at = self.point_to_utf16(engine, x, y);
        self.cursor = at;
        if !extend {
            self.selection_anchor = at;
        }
        self.clamp_selection();
    }
}

/// 处理编辑状态的按键；预编辑（marked）期间一律交给系统输入法。
/// clipboard 仅在粘贴时需要，调用方按需读取。
pub fn on_key(
    edit: &mut TextEdit,
    key: &str,
    mods: KeyMods,
    clipboard: Option<&str>,
) -> KeyOutcome {
    if edit.marked.is_some() {
        return KeyOutcome::Unhandled;
    }
    let key = key.to_ascii_lowercase();
    let modifier = mods.ctrl || mods.platform;
    if modifier {
        return match key.as_str() {
            "a" => {
                edit.select_all();
                KeyOutcome::Changed
            }
            "c" => {
                let s = edit.selected_text();
                if s.is_empty() {
                    KeyOutcome::Unhandled
                } else {
                    KeyOutcome::Copy(s)
                }
            }
            "x" => {
                let s = edit.selected_text();
                if s.is_empty() {
                    KeyOutcome::Unhandled
                } else {
                    edit.delete_selection();
                    KeyOutcome::Cut(s)
                }
            }
            "v" => match clipboard {
                Some(text) if !text.is_empty() => {
                    let clean = text.replace("\r\n", "\n").replace('\r', "\n");
                    edit.replace(None, &clean, None);
                    KeyOutcome::Changed
                }
                _ => KeyOutcome::Unhandled,
            },
            "z" => {
                let done = if mods.shift { edit.redo() } else { edit.undo() };
                if done {
                    KeyOutcome::Changed
                } else {
                    KeyOutcome::Unhandled
                }
            }
            "y" => {
                if edit.redo() {
                    KeyOutcome::Changed
                } else {
                    KeyOutcome::Unhandled
                }
            }
            _ => KeyOutcome::Unhandled,
        };
    }
    if mods.alt {
        return KeyOutcome::Unhandled;
    }
    match key.as_str() {
        "escape" | "esc" => KeyOutcome::Cancel,
        "enter" | "return" => {
            if mods.shift {
                edit.replace(None, "\n", None);
                KeyOutcome::Changed
            } else {
                KeyOutcome::Commit
            }
        }
        "backspace" => {
            edit.backspace();
            KeyOutcome::Changed
        }
        "delete" => {
            edit.delete_forward();
            KeyOutcome::Changed
        }
        "left" | "arrowleft" => {
            edit.move_cursor(CaretMove::Left, mods.shift);
            KeyOutcome::Changed
        }
        "right" | "arrowright" => {
            edit.move_cursor(CaretMove::Right, mods.shift);
            KeyOutcome::Changed
        }
        "up" | "arrowup" => {
            edit.move_cursor(CaretMove::Up, mods.shift);
            KeyOutcome::Changed
        }
        "down" | "arrowdown" => {
            edit.move_cursor(CaretMove::Down, mods.shift);
            KeyOutcome::Changed
        }
        "home" => {
            edit.move_cursor(CaretMove::Home, mods.shift);
            KeyOutcome::Changed
        }
        "end" => {
            edit.move_cursor(CaretMove::End, mods.shift);
            KeyOutcome::Changed
        }
        _ => KeyOutcome::Unhandled,
    }
}

pub fn utf16_to_byte(s: &str, utf16_idx: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units >= utf16_idx {
            return byte_idx;
        }
        let next = units + ch.len_utf16();
        if next > utf16_idx {
            // 落在代理对中间：吸附到字符起点
            return byte_idx;
        }
        units = next;
    }
    s.len()
}

pub fn byte_to_utf16(s: &str, byte_idx: usize) -> usize {
    s.char_indices()
        .take_while(|(i, _)| *i < byte_idx.min(s.len()))
        .map(|(_, c)| c.len_utf16())
        .sum()
}

/// 文字框四角与旋转/翻转按钮的几何（逻辑坐标，角度为顺时针度数）
#[derive(Clone, Copy, Debug)]
pub struct TextBoxFrame {
    pub center: (f64, f64),
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    /// 顺序：0=左上 1=右上 2=左下 3=右下（均已旋转）
    pub corners: [(f64, f64); 4],
    pub top_mid: (f64, f64),
    pub knob: (f64, f64),
    pub flip_h_pos: (f64, f64),
    pub flip_v_pos: (f64, f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextBoxHit {
    Corner(usize),
    Rotate,
    FlipH,
    FlipV,
}

const ROTATE_KNOB_OFFSET: f64 = 26.0;
const FLIP_BTN_OFFSET_X: f64 = 26.0;
const FLIP_BTN_OFFSET_Y: f64 = 22.0;

impl TextBoxFrame {
    pub fn new(anchor: (f64, f64), size: (f64, f64), rotation: f64) -> Self {
        let (w, h) = (size.0.max(1.0), size.1.max(1.0));
        let center = (anchor.0 + w / 2.0, anchor.1 + h / 2.0);
        let r = rotation.to_radians();
        let (s, c) = (r.sin(), r.cos());
        let local = |lx: f64, ly: f64| -> (f64, f64) {
            (center.0 + lx * c - ly * s, center.1 + lx * s + ly * c)
        };
        let corners = [
            local(-w / 2.0, -h / 2.0),
            local(w / 2.0, -h / 2.0),
            local(-w / 2.0, h / 2.0),
            local(w / 2.0, h / 2.0),
        ];
        let top_mid = local(0.0, -h / 2.0);
        let knob = local(0.0, -h / 2.0 - ROTATE_KNOB_OFFSET);
        let flip_h_pos = local(-FLIP_BTN_OFFSET_X, -h / 2.0 - FLIP_BTN_OFFSET_Y);
        let flip_v_pos = local(FLIP_BTN_OFFSET_X, -h / 2.0 - FLIP_BTN_OFFSET_Y);
        Self {
            center,
            width: w,
            height: h,
            rotation,
            corners,
            top_mid,
            knob,
            flip_h_pos,
            flip_v_pos,
        }
    }

    pub fn hit(&self, pos: (f32, f32)) -> Option<TextBoxHit> {
        let p = (pos.0 as f64, pos.1 as f64);
        let dist = |q: (f64, f64)| ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt();
        if dist(self.knob) <= 11.0 {
            return Some(TextBoxHit::Rotate);
        }
        if dist(self.flip_h_pos) <= 11.0 {
            return Some(TextBoxHit::FlipH);
        }
        if dist(self.flip_v_pos) <= 11.0 {
            return Some(TextBoxHit::FlipV);
        }
        for (i, c) in self.corners.iter().enumerate() {
            if dist(*c) <= 9.0 {
                return Some(TextBoxHit::Corner(i));
            }
        }
        None
    }

    pub fn contains(&self, pos: (f32, f32)) -> bool {
        let p = (pos.0 as f64, pos.1 as f64);
        let dx = p.0 - self.center.0;
        let dy = p.1 - self.center.1;
        let r = self.rotation.to_radians();
        let lx = dx * r.cos() + dy * r.sin();
        let ly = -dx * r.sin() + dy * r.cos();
        lx.abs() <= self.width / 2.0 + 4.0 && ly.abs() <= self.height / 2.0 + 2.0
    }
}

/// 旋转后的指定角点世界坐标
pub fn text_box_corner_world(
    anchor: (f64, f64),
    size: (f64, f64),
    corner: usize,
    rotation_deg: f64,
) -> (f64, f64) {
    TextBoxFrame::new(anchor, size, rotation_deg).corners[corner.min(3)]
}

/// 拖动角点缩放后，保持对角固定时的新锚点（支持任意旋转角度）
pub fn text_box_resize_anchor(
    fixed: (f64, f64),
    corner: usize,
    new_size: (f64, f64),
    rotation_deg: f64,
) -> (f64, f64) {
    let r = rotation_deg.to_radians();
    let (s, c) = (r.sin(), r.cos());
    let vx = match corner {
        0 | 2 => -new_size.0 / 2.0,
        _ => new_size.0 / 2.0,
    };
    let vy = match corner {
        0 | 1 => -new_size.1 / 2.0,
        _ => new_size.1 / 2.0,
    };
    let rx = vx * c - vy * s;
    let ry = vx * s + vy * c;
    let cx = fixed.0 + rx;
    let cy = fixed.1 + ry;
    (cx - new_size.0 / 2.0, cy - new_size.1 / 2.0)
}

/// 将相对锚点的未旋转文字局部点按镜像与顺时针旋转映射到同一锚点坐标
pub fn transform_text_local(
    point: (f64, f64),
    size: (f64, f64),
    rotation_deg: f64,
    flip_h: bool,
    flip_v: bool,
) -> (f64, f64) {
    let cx = size.0 / 2.0;
    let cy = size.1 / 2.0;
    let mut lx = point.0 - cx;
    let mut ly = point.1 - cy;
    if flip_h {
        lx = -lx;
    }
    if flip_v {
        ly = -ly;
    }
    let r = rotation_deg.to_radians();
    let (s, c) = (r.sin(), r.cos());
    (cx + lx * c - ly * s, cy + lx * s + ly * c)
}

/// 文字框角点：0=左上 1=右上 2=左下 3=右下。返回被拖角对角（固定角）的坐标。
pub fn text_box_fixed_corner(anchor: (f64, f64), size: (f64, f64), corner: usize) -> (f64, f64) {
    match corner {
        0 => (anchor.0 + size.0, anchor.1 + size.1),
        1 => (anchor.0, anchor.1 + size.1),
        2 => (anchor.0 + size.0, anchor.1),
        _ => anchor,
    }
}

/// 由固定角与新尺寸反推新的文字左上角锚点
pub fn text_box_anchor_from_fixed(
    fixed: (f64, f64),
    new_size: (f64, f64),
    corner: usize,
) -> (f64, f64) {
    match corner {
        0 => (fixed.0 - new_size.0, fixed.1 - new_size.1),
        1 => (fixed.0, fixed.1 - new_size.1),
        2 => (fixed.0 - new_size.0, fixed.1),
        _ => fixed,
    }
}

/// 角点拖拽缩放倍率：指针到固定角距离 / 初始对角距离
pub fn text_box_scale(fixed: (f64, f64), pointer: (f64, f64), start_diag: f64) -> f64 {
    let dx = pointer.0 - fixed.0;
    let dy = pointer.1 - fixed.1;
    ((dx * dx + dy * dy).sqrt() / start_diag.max(1e-6)).clamp(0.02, 50.0)
}

/// 文字框四角在给定矩形内的位置（逻辑坐标）
pub fn text_handle_points(rect: (f32, f32, f32, f32)) -> [(f32, f32); 4] {
    let (x, y, w, h) = rect;
    [(x, y), (x + w, y), (x, y + h), (x + w, y + h)]
}

/// 命中 8px 左右的手柄热区，返回角点序号
pub fn text_handle_hit(rect: (f32, f32, f32, f32), pos: (f32, f32)) -> Option<usize> {
    const HIT: f32 = 9.0;
    for (i, (cx, cy)) in text_handle_points(rect).into_iter().enumerate() {
        if (pos.0 - cx).abs() <= HIT && (pos.1 - cy).abs() <= HIT {
            return Some(i);
        }
    }
    None
}

/// 兼容旧调用名：返回 None 时的默认替换范围由 TextEdit 自己决定（当前选区）
pub fn text_replace(
    edit: &mut TextEdit,
    range_utf16: Option<Range<usize>>,
    new_text: &str,
    new_selected_range: Option<Range<usize>>,
) {
    edit.replace(range_utf16, new_text, new_selected_range);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit_with(text: &str) -> TextEdit {
        TextEdit::from_existing((0.0, 0.0), 1.0, Style::default(), None, text.to_string())
    }

    #[test]
    fn utf16_helpers_handle_chinese_and_emoji() {
        let s = "a中😀b";
        assert_eq!(s.encode_utf16().count(), 5);
        assert_eq!(utf16_to_byte(s, 0), 0);
        assert_eq!(utf16_to_byte(s, 1), 1);
        assert_eq!(utf16_to_byte(s, 2), 4);
        assert_eq!(utf16_to_byte(s, 4), 8);
        assert_eq!(utf16_to_byte(s, 5), 9);
        assert_eq!(byte_to_utf16(s, 4), 2);
        assert_eq!(byte_to_utf16(s, 9), 5);
        // 代理对中间的索引吸附到字符起点，不越界
        assert_eq!(utf16_to_byte(s, 3), 4);
    }

    #[test]
    fn text_replace_supports_ime_marked_then_commit() {
        let mut edit = edit_with("");
        // 输入拼音预编辑 nihao
        text_replace(&mut edit, None, "nihao", Some(0..5));
        assert_eq!(edit.text, "nihao");
        assert_eq!(edit.marked, Some(0..5));
        // 替换为“你好”并提交
        text_replace(&mut edit, Some(0..5), "你好", None);
        assert_eq!(edit.text, "你好");
        assert_eq!(edit.marked, None);
        assert_eq!(edit.cursor, 2);
        // 追加 emoji（代理对）
        text_replace(&mut edit, None, "😀", Some(0..2));
        assert_eq!(edit.text, "你好😀");
        assert_eq!(edit.marked, Some(2..4));
        text_replace(&mut edit, Some(2..4), "", None);
        assert_eq!(edit.text, "你好");
        assert_eq!(edit.cursor, 2);
    }

    #[test]
    fn marked_composition_coalesces_into_one_undo_step() {
        let mut edit = edit_with("ab");
        // 组词开始
        text_replace(&mut edit, Some(2..2), "n", Some(0..1));
        assert_eq!(edit.text, "abn");
        assert_eq!(edit.marked, Some(2..3));
        // 组词更新
        text_replace(&mut edit, Some(2..3), "ni", Some(0..2));
        assert_eq!(edit.text, "abni");
        // 提交
        text_replace(&mut edit, Some(2..4), "你", None);
        assert_eq!(edit.text, "ab你");
        assert_eq!(edit.marked, None);
        // 一次撤销回到组词前
        assert!(edit.undo());
        assert_eq!(edit.text, "ab");
        assert_eq!(edit.cursor, 2);
        assert!(edit.redo());
        assert_eq!(edit.text, "ab你");
    }

    #[test]
    fn marked_range_covers_all_preedit_while_selection_is_relative() {
        let mut edit = edit_with("");
        text_replace(&mut edit, None, "nihao", Some(1..3));
        assert_eq!(edit.marked, Some(0..5));
        assert_eq!(edit.selection(), 1..3);
        let (sel, reversed) = edit.utf16_selection();
        assert_eq!(sel, 1..3);
        assert!(!reversed);
        // 提交整段
        text_replace(&mut edit, Some(0..5), "你好", None);
        assert_eq!(edit.text, "你好");
        assert_eq!(edit.marked, None);
        assert_eq!(edit.selection(), 2..2);
    }

    #[test]
    fn marked_blocks_editing_keys_and_does_not_double_insert() {
        let mut edit = edit_with("ni");
        edit.replace(Some(0..2), "ni", Some(0..2));
        assert_eq!(on_key(&mut edit, "enter", KeyMods::default(), None), KeyOutcome::Unhandled);
        assert_eq!(on_key(&mut edit, "escape", KeyMods::default(), None), KeyOutcome::Unhandled);
        assert_eq!(on_key(&mut edit, "backspace", KeyMods::default(), None), KeyOutcome::Unhandled);
        assert_eq!(edit.text, "ni");
        assert_eq!(edit.marked, Some(0..2));
    }

    #[test]
    fn shift_enter_inserts_newline_and_enter_commits() {
        let mut edit = edit_with("你");
        let shift = KeyMods { shift: true, ..Default::default() };
        assert_eq!(on_key(&mut edit, "enter", shift, None), KeyOutcome::Changed);
        assert_eq!(edit.text, "你\n");
        assert_eq!(edit.cursor, 2);
        assert_eq!(on_key(&mut edit, "enter", KeyMods::default(), None), KeyOutcome::Commit);
        assert_eq!(edit.text, "你\n");
        assert_eq!(on_key(&mut edit, "escape", KeyMods::default(), None), KeyOutcome::Cancel);
    }

    #[test]
    fn backspace_and_delete_operate_on_grapheme_clusters() {
        let mut edit = edit_with("a中e\u{301}😀b");
        // 光标在末尾
        on_key(&mut edit, "backspace", KeyMods::default(), None);
        assert_eq!(edit.text, "a中e\u{301}😀");
        on_key(&mut edit, "backspace", KeyMods::default(), None);
        assert_eq!(edit.text, "a中e\u{301}");
        on_key(&mut edit, "backspace", KeyMods::default(), None);
        assert_eq!(edit.text, "a中");
        edit.move_cursor(CaretMove::Home, false);
        on_key(&mut edit, "delete", KeyMods::default(), None);
        assert_eq!(edit.text, "中");
    }

    #[test]
    fn selection_replacement_and_clipboard_keys() {
        let mut edit = edit_with("你好世界");
        edit.selection_anchor = 0;
        edit.cursor = 2;
        assert_eq!(on_key(&mut edit, "c", KeyMods { platform: true, ..Default::default() }, None), KeyOutcome::Copy("你好".to_string()));
        assert_eq!(on_key(&mut edit, "x", KeyMods { platform: true, ..Default::default() }, None), KeyOutcome::Cut("你好".to_string()));
        assert_eq!(edit.text, "世界");
        // 剪切后光标在开头，粘贴插入到光标处
        assert_eq!(on_key(&mut edit, "v", KeyMods { platform: true, ..Default::default() }, Some("世界你好")), KeyOutcome::Changed);
        assert_eq!(edit.text, "世界你好世界");
        assert_eq!(on_key(&mut edit, "a", KeyMods { ctrl: true, ..Default::default() }, None), KeyOutcome::Changed);
        assert_eq!(edit.selection(), 0..6);
        assert_eq!(on_key(&mut edit, "c", KeyMods { ctrl: true, ..Default::default() }, None), KeyOutcome::Copy("世界你好世界".to_string()));
    }

    #[test]
    fn cursor_moves_through_lines_and_extends_selection() {
        let mut edit = edit_with("ab\n中文\nx");
        edit.cursor = 0;
        edit.selection_anchor = 0;
        edit.move_cursor(CaretMove::Down, false);
        assert_eq!(edit.selection(), 3..3);
        edit.move_cursor(CaretMove::End, false);
        assert_eq!(edit.selection(), 5..5);
        // 下行保持列号，目标行较短时落到行尾
        edit.move_cursor(CaretMove::Down, false);
        assert_eq!(edit.selection(), 7..7);
        edit.move_cursor(CaretMove::Home, false);
        assert_eq!(edit.selection(), 6..6);
        edit.move_cursor(CaretMove::Right, true);
        assert_eq!(edit.selection(), 6..7);
        assert_eq!(edit.utf16_selection().1, false);
        edit.move_cursor(CaretMove::Left, false);
        assert_eq!(edit.selection(), 6..6);
    }

    #[test]
    fn replace_in_place_uses_selection_when_range_is_none() {
        let mut edit = edit_with("hello");
        edit.selection_anchor = 1;
        edit.cursor = 4;
        text_replace(&mut edit, None, "i", None);
        assert_eq!(edit.text, "hio");
        assert_eq!(edit.cursor, 2);
        // 在中间插入不破坏代理对之后的偏移
        let mut e2 = edit_with("😀");
        e2.selection_anchor = 0;
        e2.cursor = 0;
        text_replace(&mut e2, Some(0..0), "中", None);
        assert_eq!(e2.text, "中😀");
        assert_eq!(e2.cursor, 1);
    }

    #[test]
    fn text_box_corner_math_keeps_opposite_corner_fixed() {
        let anchor = (100.0, 50.0);
        let size = (80.0, 40.0);
        // 拖右下角：左上角保持不动
        let fixed = text_box_fixed_corner(anchor, size, 3);
        assert_eq!(fixed, anchor);
        assert_eq!(text_box_anchor_from_fixed(fixed, (160.0, 80.0), 3), anchor);
        // 拖左上角：右下角固定
        let fixed = text_box_fixed_corner(anchor, size, 0);
        assert_eq!(fixed, (180.0, 90.0));
        let new_anchor = text_box_anchor_from_fixed(fixed, (160.0, 80.0), 0);
        assert_eq!(new_anchor, (20.0, 10.0));
        // 拖右上角：左下固定
        let fixed = text_box_fixed_corner(anchor, size, 1);
        assert_eq!(fixed, (100.0, 90.0));
        assert_eq!(text_box_anchor_from_fixed(fixed, (160.0, 80.0), 1), (100.0, 10.0));
        // 拖左下角：右上固定
        let fixed = text_box_fixed_corner(anchor, size, 2);
        assert_eq!(fixed, (180.0, 50.0));
        assert_eq!(text_box_anchor_from_fixed(fixed, (160.0, 80.0), 2), (20.0, 50.0));
    }

    #[test]
    fn rotated_text_box_geometry_and_hits() {
        // 100x40 框，绕中心 (150,120) 顺时针 90°
        let tf = TextBoxFrame::new((100.0, 100.0), (100.0, 40.0), 90.0);
        assert!((tf.center.0 - 150.0).abs() < 1e-9);
        assert!((tf.center.1 - 120.0).abs() < 1e-9);
        // 左上角转到右上位置
        assert!((tf.corners[0].0 - 170.0).abs() < 1e-6);
        assert!((tf.corners[0].1 - 70.0).abs() < 1e-6);
        // 旋转按钮在顶部边中点外 26px：顶部边 mid 原为 (150,100) 旋转后 (170,120)，法线向右 -> knob (196,120)
        assert!((tf.knob.0 - 196.0).abs() < 1e-6);
        assert!((tf.knob.1 - 120.0).abs() < 1e-6);
        assert_eq!(tf.hit((tf.knob.0 as f32, tf.knob.1 as f32)), Some(TextBoxHit::Rotate));
        assert_eq!(
            tf.hit((tf.flip_h_pos.0 as f32, tf.flip_h_pos.1 as f32)),
            Some(TextBoxHit::FlipH)
        );
        assert_eq!(
            tf.hit((tf.flip_v_pos.0 as f32, tf.flip_v_pos.1 as f32)),
            Some(TextBoxHit::FlipV)
        );
        let c = tf.corners[3];
        assert_eq!(tf.hit((c.0 as f32, c.1 as f32)), Some(TextBoxHit::Corner(3)));
        assert!(tf.contains((150.0, 120.0)));
    }

    #[test]
    fn rotated_resize_keeps_fixed_corner() {
        let anchor = (100.0, 100.0);
        let size = (100.0, 40.0);
        let rotation = 37.0;
        for corner in 0..4 {
            let fixed = text_box_corner_world(anchor, size, corner, rotation);
            let opposite = corner ^ 3; // 0<->3, 1<->2
            let new_size = (140.0, 56.0);
            let new_anchor = text_box_resize_anchor(fixed, corner, new_size, rotation);
            let fixed_after = text_box_corner_world(new_anchor, new_size, opposite, rotation);
            assert!(
                (fixed.0 - fixed_after.0).abs() < 1e-6 && (fixed.1 - fixed_after.1).abs() < 1e-6,
                "corner {corner} fixed moved: {fixed:?} -> {fixed_after:?}"
            );
        }
    }

    #[test]
    fn transform_text_local_maps_corners() {
        let size = (100.0, 40.0);
        // 0° 不变
        let p = transform_text_local((10.0, 5.0), size, 0.0, false, false);
        assert!((p.0 - 10.0).abs() < 1e-9 && (p.1 - 5.0).abs() < 1e-9);
        // 水平镜像：x 关于中心对称
        let p = transform_text_local((10.0, 5.0), size, 0.0, true, false);
        assert!((p.0 - 90.0).abs() < 1e-9 && (p.1 - 5.0).abs() < 1e-9);
        // 90° 旋转：原锚点（左上）不再固定，中心保持 (50,20)
        let p = transform_text_local((50.0, 20.0), size, 90.0, false, true);
        assert!((p.0 - 50.0).abs() < 1e-9 && (p.1 - 20.0).abs() < 1e-9);
    }

    #[test]
    fn text_box_scale_and_handle_hit() {
        let fixed = (0.0, 0.0);
        // 指针在对角线两倍距离 -> 放大 2 倍
        assert!((text_box_scale(fixed, (60.0, 80.0), 50.0) - 2.0).abs() < 1e-9);
        // 很近 -> 收缩但不为 0
        assert!(text_box_scale(fixed, (0.0, 0.0), 50.0) >= 0.02);
        let rect = (10.0, 20.0, 100.0, 40.0);
        assert_eq!(text_handle_hit(rect, (10.0, 20.0)), Some(0));
        assert_eq!(text_handle_hit(rect, (110.0, 20.0)), Some(1));
        assert_eq!(text_handle_hit(rect, (10.0, 60.0)), Some(2));
        assert_eq!(text_handle_hit(rect, (110.0, 60.0)), Some(3));
        assert_eq!(text_handle_hit(rect, (60.0, 40.0)), None);
    }
}
