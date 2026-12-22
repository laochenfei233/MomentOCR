use crate::annotate::{
    self, Annotation, Layer, SourceTile, Style, TextEngine, Tool, FONT_SIZES, PALETTE,
    STROKE_WIDTHS,
};
use gpui::{
    canvas, div, fill, outline, point, prelude::*, px, rgb, rgba, size, App, Bounds, ClipboardItem,
    Context, Corners, DispatchPhase, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, RenderImage,
    UTF16Selection, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use gpui_platform::application;
use crate::native_window;
use crate::toolbar::{HistoryOp, TextBoxDrag};
use overlay_proto::{read_msg, write_msg, MainToPin, PinToMain};
use std::cell::RefCell;
use std::io::{BufReader, BufWriter};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const PIN_TOOLS: [Tool; 6] = [
    Tool::Pen,
    Tool::Arrow,
    Tool::Rectangle,
    Tool::Ellipse,
    Tool::Text,
    Tool::Highlighter,
];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Debug)]
enum PinBtn {
    Tool(Tool),
    Color(usize),
    Width(usize),
    FontSize(usize),
    Bold,
    Italic,
    Undo,
    Redo,
    Done,
    MenuCopy,
    MenuSave,
    MenuTopmost,
    MenuOpacity(usize),
    MenuAnnotate,
    MenuPick,
    MenuThrough,
    MenuClose,
}

#[derive(Clone)]
struct HitBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: String,
    btn: PinBtn,
    active: bool,
    swatch: Option<[u8; 3]>,
    icon: Option<&'static str>,
    primary: bool,
}

impl HitBox {
    fn btn_is_menu_item(&self) -> bool {
        matches!(
            self.btn,
            PinBtn::MenuCopy
                | PinBtn::MenuSave
                | PinBtn::MenuTopmost
                | PinBtn::MenuAnnotate
                | PinBtn::MenuPick
                | PinBtn::MenuThrough
                | PinBtn::MenuClose
        )
    }
}

struct Item {
    annotation: Annotation,
    layer: Option<Layer>,
    image: Option<std::sync::Arc<RenderImage>>,
}

struct PinState {
    label: String,
    temp_dir: PathBuf,
    scale: f32,
    x: i32,
    y: i32,
    base_w: u32,
    base_h: u32,
    base_pixels: Vec<u8>,
    image: std::sync::Arc<RenderImage>,
    opacity: f32,
    topmost: bool,
    through: bool,
    annotating: bool,
    picking: bool,
    active_tool: Option<Tool>,
    style: Style,
    annotations: Vec<Item>,
    undo_ops: Vec<HistoryOp>,
    undone: Vec<HistoryOp>,
    draft: Option<Annotation>,
    text_edit: Option<crate::toolbar::TextEdit>,
    text_box_drag: Option<TextBoxDrag>,
    text_rotate_drag: Option<crate::toolbar::TextRotateDrag>,
    edit_drag: Option<crate::toolbar::TextEditDrag>,
    menu: Option<(f32, f32)>,
    toast: Option<(String, u64)>,
    hidden: bool,
    resizing: Option<(f32, f32)>,
    // Windows 下手动拖动：(按下时光标屏坐标 x/y, 窗口原点 x/y)
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    moving: Option<(i32, i32, i32, i32)>,
    engine: TextEngine,
    last_click_ms: u64,
    writer: Mutex<BufWriter<std::io::Stdout>>,
    pin_view: Option<gpui::Entity<PinView>>,
    native_window: Option<native_window::NativeWindow>,
}

impl PinState {
    fn send(&self, msg: &PinToMain) {
        if let Ok(mut w) = self.writer.lock() {
            let _ = write_msg(&mut *w, msg);
        }
    }

    fn notify_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), now_ms()));
    }

    fn refresh_image(&mut self) {
        let rgba = image::RgbaImage::from_raw(self.base_w, self.base_h, self.base_pixels.clone())
            .unwrap_or_else(|| image::RgbaImage::new(1, 1));
        self.image = std::sync::Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(
            vec![image::Frame::new(rgba)],
        )));
    }

    fn source_tile(&self) -> SourceTile {
        SourceTile {
            rect: (0.0, 0.0, self.base_w as f64, self.base_h as f64),
            px_width: self.base_w,
            px_height: self.base_h,
            pixels: annotate::TilePixels::Cpu(std::sync::Arc::new(self.base_pixels.clone())),
        }
    }

    fn content_pixel(&self, p: (f32, f32), win: (f32, f32)) -> (f64, f64) {
        let cx = p.0 as f64 / win.0.max(1.0) as f64 * self.base_w as f64;
        let cy = p.1 as f64 / win.1.max(1.0) as f64 * self.base_h as f64;
        (cx.clamp(0.0, self.base_w as f64 - 0.01), cy.clamp(0.0, self.base_h as f64 - 0.01))
    }

    fn sample_base(&self, cx: f64, cy: f64) -> [u8; 3] {
        let x = cx.floor() as i64;
        let y = cy.floor() as i64;
        if x < 0 || y < 0 || x >= self.base_w as i64 || y >= self.base_h as i64 {
            return [0, 0, 0];
        }
        let i = (y as usize * self.base_w as usize + x as usize) * 4;
        [self.base_pixels[i + 2], self.base_pixels[i + 1], self.base_pixels[i]]
    }

    fn refresh_layer(&mut self, idx: usize) {
        if idx >= self.annotations.len() {
            return;
        }
        let a = self.annotations[idx].annotation.clone();
        let base = &self.base_pixels;
        let w = self.base_w;
        let h = self.base_h;
        let layer = a.build_layer(
            &|gx, gy| {
                let x = gx.floor() as i64;
                let y = gy.floor() as i64;
                if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
                    return [0, 0, 0];
                }
                let i = (y as usize * w as usize + x as usize) * 4;
                [base[i + 2], base[i + 1], base[i]]
            },
            &mut self.engine,
        );
        let image = layer.to_image();
        self.annotations[idx].layer = Some(layer);
        self.annotations[idx].image = Some(image);
    }

    fn add_annotation(&mut self, a: Annotation) {
        self.undone.clear();
        let index = self.annotations.len();
        self.annotations.push(Item {
            annotation: a.clone(),
            layer: None,
            image: None,
        });
        self.refresh_layer(index);
        self.undo_ops
            .push(HistoryOp::Add { index, annotation: a });
    }

    fn replace_annotation(&mut self, idx: usize, a: Annotation) {
        if idx >= self.annotations.len() {
            return;
        }
        let before = self.annotations[idx].annotation.clone();
        self.annotations[idx].annotation = a.clone();
        self.undone.clear();
        self.undo_ops
            .push(HistoryOp::Replace { index: idx, before, after: a });
        self.refresh_layer(idx);
    }

    fn remove_annotation_at(&mut self, idx: usize) -> bool {
        if idx >= self.annotations.len() {
            return false;
        }
        let item = self.annotations.remove(idx);
        self.undone.clear();
        self.undo_ops
            .push(HistoryOp::Delete { index: idx, annotation: item.annotation });
        true
    }

    fn undo(&mut self) -> bool {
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
            }
            HistoryOp::Delete { index, annotation } => {
                let idx = (*index).min(self.annotations.len());
                self.annotations.insert(
                    idx,
                    Item { annotation: annotation.clone(), layer: None, image: None },
                );
                self.refresh_layer(idx);
            }
            HistoryOp::Replace { index, before, .. } => {
                if *index < self.annotations.len() {
                    self.annotations[*index].annotation = before.clone();
                    self.refresh_layer(*index);
                }
            }
        }
        self.undone.push(op);
        true
    }

    fn redo(&mut self) -> bool {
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
                self.refresh_layer(idx);
            }
            HistoryOp::Delete { index, .. } => {
                if *index < self.annotations.len() {
                    self.annotations.remove(*index);
                }
            }
            HistoryOp::Replace { index, after, .. } => {
                if *index < self.annotations.len() {
                    self.annotations[*index].annotation = after.clone();
                    self.refresh_layer(*index);
                }
            }
        }
        self.undo_ops.push(op);
        true
    }

    fn hit_annotation(&mut self, p: (f64, f64)) -> Option<usize> {
        for idx in (0..self.annotations.len()).rev() {
            let a = &self.annotations[idx].annotation;
            if a.contains(p, &mut self.engine) {
                return Some(idx);
            }
        }
        None
    }

    fn begin_text_edit(&mut self, anchor: (f64, f64), factor: f32) {
        self.text_box_drag = None;
        self.text_rotate_drag = None;
        self.edit_drag = None;
        self.text_edit = Some(crate::toolbar::TextEdit::new(anchor, factor, self.style, None));
    }

    fn toggle_edit_flip(&mut self, horizontal: bool) {
        if let Some(edit) = self.text_edit.as_mut() {
            if horizontal {
                edit.flip_h = !edit.flip_h;
            } else {
                edit.flip_v = !edit.flip_v;
            }
        }
    }

    fn begin_text_reedit(&mut self, idx: usize, factor: f32) -> bool {
        let Some(item) = self.annotations.get(idx) else {
            return false;
        };
        let a = &item.annotation;
        if a.tool != Tool::Text {
            return false;
        }
        let s = factor.max(0.01);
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
        let mut te = crate::toolbar::TextEdit::from_existing(
            a.start,
            factor,
            logical,
            Some(idx),
            a.text.clone(),
        );
        te.rotation = a.rotation;
        te.flip_h = a.flip_h;
        te.flip_v = a.flip_v;
        self.text_edit = Some(te);
        true
    }

    fn layers(&self) -> Vec<Layer> {
        let editing = self.text_edit.as_ref().and_then(|e| e.edit_index);
        self.annotations
            .iter()
            .enumerate()
            .filter(|(idx, _)| editing != Some(*idx))
            .filter_map(|(_, i)| i.layer.clone())
            .collect()
    }

    fn commit_annotations(&mut self) {
        if self.annotations.is_empty() {
            self.text_edit = None;
            self.draft = None;
            return;
        }
        let layers = self.layers();
        let tiles = vec![self.source_tile()];
        if let Ok(px) = annotate::compose_selection(
            &tiles,
            (0.0, 0.0, self.base_w as f64, self.base_h as f64),
            &layers,
            true,
        ) {
            self.base_pixels = px;
            self.refresh_image();
        }
        self.annotations.clear();
        self.undo_ops.clear();
        self.undone.clear();
        self.draft = None;
        self.text_edit = None;
        self.text_box_drag = None;
    }

    fn finish_text_edit(&mut self) {
        self.text_box_drag = None;
        self.text_rotate_drag = None;
        self.edit_drag = None;
        let Some(edit) = self.text_edit.take() else {
            return;
        };
        let text = edit.commit_text();
        let existing = edit.edit_index.filter(|i| *i < self.annotations.len());
        if text.is_empty() {
            if let Some(idx) = existing {
                self.remove_annotation_at(idx);
            }
            return;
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
            Some(idx) => self.replace_annotation(idx, a),
            None => self.add_annotation(a),
        }
    }

    fn transform_pixels(&mut self, rotate_cw: bool, rotate_ccw: bool, flip_h: bool, flip_v: bool) {
        self.commit_annotations();
        transform_bgra(
            &mut self.base_pixels,
            &mut self.base_w,
            &mut self.base_h,
            rotate_cw,
            rotate_ccw,
            flip_h,
            flip_v,
        );
        self.refresh_image();
    }

    fn export_png(&mut self, copy: bool) -> Option<PinToMain> {
        let layers = self.layers();
        let tiles = vec![self.source_tile()];
        let pixels = match annotate::compose_selection(
            &tiles,
            (0.0, 0.0, self.base_w as f64, self.base_h as f64),
            &layers,
            true,
        ) {
            Ok(px) => px,
            Err(e) => {
                self.notify_toast(format!("导出失败：{e}"));
                return None;
            }
        };
        let (w, h) = (self.base_w, self.base_h);
        let alpha = (self.opacity.clamp(0.05, 1.0) * 255.0).round() as u8;
        let mut rgba = vec![0u8; pixels.len()];
        for (src, dst) in pixels.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = alpha;
        }
        let path = self.temp_dir.join(format!("gpui-pin-{}-{}.png", self.label, now_ms()));
        let Some(img) = image::RgbaImage::from_raw(w, h, rgba) else {
            self.notify_toast("导出失败：图像缓冲不匹配");
            return None;
        };
        if let Err(e) = img.save(&path) {
            self.notify_toast(format!("导出失败：{e}"));
            return None;
        }
        let path_str = path.to_string_lossy().to_string();
        if copy {
            self.notify_toast("已复制到剪贴板");
            Some(PinToMain::Copy { path: path_str })
        } else {
            self.notify_toast("已保存到桌面");
            Some(PinToMain::Save { path: path_str })
        }
    }
}

fn configure_pin_window(window: &mut Window, state: &mut PinState) {
    let Some(ptr) = native_window::from_window(window) else {
        return;
    };
    state.native_window = Some(ptr);
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::{AnyObject, Bool};
        // SAFETY: 只配置当前窗口属性
        unsafe {
            let _: () = msg_send![ptr, setStyleMask: 8usize];
            let _: () = msg_send![ptr, setLevel: if state.topmost { 3i64 } else { 0i64 }];
            let _: () = msg_send![ptr, setCollectionBehavior: (1usize | (1usize << 8))];
            let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![ptr, setOpaque: Bool::NO];
            let _: () = msg_send![ptr, setHasShadow: Bool::YES];
            let _: () = msg_send![ptr, setAlphaValue: state.opacity as f64];
            let _: () =
                msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        native_window::configure_pin(ptr, state.topmost);
    }
}

pub(crate) fn transform_bgra(
    pixels: &mut Vec<u8>,
    w: &mut u32,
    h: &mut u32,
    rotate_cw: bool,
    rotate_ccw: bool,
    flip_h: bool,
    flip_v: bool,
) {
    let get = |src: &[u8], sw: u32, x: u32, y: u32| -> [u8; 4] {
        let i = (y as usize * sw as usize + x as usize) * 4;
        [src[i], src[i + 1], src[i + 2], src[i + 3]]
    };
    if rotate_cw || rotate_ccw {
        let (sw, sh) = (*w, *h);
        let (nw, nh) = (sh, sw);
        let mut dst = vec![0u8; (nw * nh * 4) as usize];
        for dy in 0..nh {
            for dx in 0..nw {
                let (sx, sy) = if rotate_cw {
                    (dy, sh - 1 - dx)
                } else {
                    (sh - 1 - dy, dx)
                };
                let p = get(pixels, sw, sx, sy);
                let di = (dy as usize * nw as usize + dx as usize) * 4;
                dst[di..di + 4].copy_from_slice(&p);
            }
        }
        *w = nw;
        *h = nh;
        *pixels = dst;
    }
    if flip_h || flip_v {
        let (sw, sh) = (*w, *h);
        let mut dst = vec![0u8; (sw * sh * 4) as usize];
        for y in 0..sh {
            for x in 0..sw {
                let sx = if flip_h { sw - 1 - x } else { x };
                let sy = if flip_v { sh - 1 - y } else { y };
                let p = get(pixels, sw, sx, sy);
                let di = (y as usize * sw as usize + x as usize) * 4;
                dst[di..di + 4].copy_from_slice(&p);
            }
        }
        *pixels = dst;
    }
}

fn toolbar_layout(state: &PinState, win_w: f32, win_h: f32) -> Vec<HitBox> {
    let mut boxes = Vec::new();
    let mut x = 8.0f32;
    let mut y = 8.0f32;
    for &t in &PIN_TOOLS {
        boxes.push(HitBox {
            x,
            y,
            w: 36.0,
            h: 26.0,
            label: t.label().to_string(),
            btn: PinBtn::Tool(t),
            active: state.active_tool == Some(t),
            swatch: None,
            icon: Some(crate::icons::tool_icon_name(t)),
            primary: false,
        });
        x += 38.0;
    }
    x += 4.0;
    for (i, c) in PALETTE.iter().take(7).enumerate() {
        boxes.push(HitBox {
            x,
            y,
            w: 18.0,
            h: 26.0,
            label: String::new(),
            btn: PinBtn::Color(i),
            active: state.style.color == *c,
            swatch: Some(*c),
            icon: None,
            primary: false,
        });
        x += 20.0;
    }
    x += 4.0;
    for (i, w) in STROKE_WIDTHS.iter().enumerate() {
        boxes.push(HitBox {
            x,
            y,
            w: 24.0,
            h: 26.0,
            label: format!("{w:.0}"),
            btn: PinBtn::Width(i),
            active: (state.style.stroke_width - STROKE_WIDTHS[i]).abs() < 0.01,
            swatch: None,
            icon: None,
            primary: false,
        });
        x += 26.0;
    }
    let row1_end = x.min(win_w - 4.0);

    let mut x = 8.0f32;
    let y = 38.0f32;
    for (i, _) in FONT_SIZES.iter().take(2).enumerate() {
        boxes.push(HitBox {
            x,
            y,
            w: 28.0,
            h: 24.0,
            label: format!("{:.0}", FONT_SIZES[i]),
            btn: PinBtn::FontSize(i),
            active: (state.style.font_size - FONT_SIZES[i]).abs() < 0.01,
            swatch: None,
            icon: None,
            primary: false,
        });
        x += 30.0;
    }
    for (btn, label, active, w) in [
        (PinBtn::Bold, "B".to_string(), state.style.bold, 24.0),
        (PinBtn::Italic, "I".to_string(), state.style.italic, 24.0),
        (PinBtn::Undo, String::new(), false, 30.0),
        (PinBtn::Redo, String::new(), false, 30.0),
        (PinBtn::Done, "完成".to_string(), false, 56.0),
    ] {
        boxes.push(HitBox {
            x,
            y,
            w,
            h: 24.0,
            label,
            btn: btn.clone(),
            active,
            swatch: None,
            icon: match btn {
                PinBtn::Undo => Some("undo"),
                PinBtn::Redo => Some("redo"),
                PinBtn::Done => Some("check"),
                _ => None,
            },
            primary: matches!(btn, PinBtn::Done),
        });
        x += w + 2.0;
    }
    let _ = (row1_end, win_h);
    boxes
}

fn push_menu_box(
    boxes: &mut Vec<HitBox>,
    x: f32,
    y: &mut f32,
    label: &str,
    btn: PinBtn,
    active: bool,
    w: f32,
) {
    let icon = match &btn {
        PinBtn::MenuCopy => Some("copy"),
        PinBtn::MenuSave => Some("save"),
        PinBtn::MenuTopmost => Some("check"),
        PinBtn::MenuAnnotate => Some("pen"),
        PinBtn::MenuPick => Some("pipette"),
        PinBtn::MenuThrough => Some("through"),
        PinBtn::MenuClose => Some("x"),
        _ => None,
    };
    boxes.push(HitBox {
        x,
        y: *y,
        w,
        h: 26.0,
        label: label.to_string(),
        btn,
        active,
        swatch: None,
        icon,
        primary: false,
    });
    *y += 28.0;
}

fn menu_layout(state: &PinState, win_w: f32, win_h: f32) -> Option<(f32, f32, f32, f32, Vec<HitBox>)> {
    let (mx, my) = state.menu?;
    let mw = 190.0f32;
    let mh = 250.0f32;
    let px0 = mx.clamp(4.0, (win_w - mw - 4.0).max(4.0));
    let py0 = my.clamp(4.0, (win_h - mh - 4.0).max(4.0));
    let mut boxes = Vec::new();
    let mut y = py0 + 6.0;
    let x = px0 + 6.0;
    let full = mw - 12.0;
    push_menu_box(&mut boxes, x, &mut y, "复制图片", PinBtn::MenuCopy, false, full);
    push_menu_box(&mut boxes, x, &mut y, "保存到桌面", PinBtn::MenuSave, false, full);
    push_menu_box(&mut boxes, x, &mut y, "始终置顶", PinBtn::MenuTopmost, state.topmost, full);
    let y_op = y;
    y += 28.0;
    for (i, v) in [1.0f32, 0.8, 0.6, 0.4].iter().enumerate() {
        boxes.push(HitBox {
            x: px0 + mw - 6.0 - (4.0 - i as f32) * 28.0,
            y: y_op,
            w: 26.0,
            h: 26.0,
            label: format!("{:.0}", v * 100.0),
            btn: PinBtn::MenuOpacity(i),
            active: (state.opacity - v).abs() < 0.01,
            swatch: None,
            icon: None,
            primary: false,
        });
    }
    push_menu_box(&mut boxes, x, &mut y, "标注 (空格)", PinBtn::MenuAnnotate, false, full);
    push_menu_box(&mut boxes, x, &mut y, "取色", PinBtn::MenuPick, false, full);
    push_menu_box(&mut boxes, x, &mut y, "鼠标穿透", PinBtn::MenuThrough, false, full);
    push_menu_box(&mut boxes, x, &mut y, "关闭", PinBtn::MenuClose, false, full);
    Some((px0, py0, mw, y - py0 + 6.0, boxes))
}

struct PinView {
    shared: Rc<RefCell<PinState>>,
    focus: FocusHandle,
}

impl PinView {
    fn new(shared: Rc<RefCell<PinState>>, cx: &mut Context<Self>) -> Self {
        Self {
            shared,
            focus: cx.focus_handle(),
        }
    }
}

fn notify_pin(shared: &Rc<RefCell<PinState>>, cx: &mut App) {
    let view = shared.borrow().pin_view.clone();
    if let Some(view) = view {
        view.update(cx, |_, cx| cx.notify());
    }
}

fn execute_pin_btn(
    shared: &Rc<RefCell<PinState>>,
    btn: PinBtn,
    window: &mut Window,
    cx: &mut App,
) {
    let mut outbound: Option<PinToMain> = None;
    let mut quit = false;
    {
        let mut st = shared.borrow_mut();
        match btn {
            PinBtn::Tool(tool) => {
                if st.text_edit.is_some() {
                    st.finish_text_edit();
                }
                st.active_tool = if st.active_tool == Some(tool) {
                    None
                } else {
                    Some(tool)
                };
            }
            PinBtn::Color(i) => st.style.color = PALETTE[i],
            PinBtn::Width(i) => st.style.stroke_width = STROKE_WIDTHS[i],
            PinBtn::FontSize(i) => st.style.font_size = FONT_SIZES[i],
            PinBtn::Bold => st.style.bold = !st.style.bold,
            PinBtn::Italic => st.style.italic = !st.style.italic,
            PinBtn::Undo => {
                if let Some(edit) = st.text_edit.as_mut() {
                    edit.undo();
                } else {
                    st.undo();
                }
            }
            PinBtn::Redo => {
                if let Some(edit) = st.text_edit.as_mut() {
                    edit.redo();
                } else {
                    st.redo();
                }
            }
            PinBtn::Done => {
                st.commit_annotations();
                st.annotating = false;
                st.picking = false;
                st.active_tool = None;
            }
            PinBtn::MenuCopy => {
                st.menu = None;
                outbound = st.export_png(true);
            }
            PinBtn::MenuSave => {
                st.menu = None;
                outbound = st.export_png(false);
            }
            PinBtn::MenuTopmost => {
                st.menu = None;
                st.topmost = !st.topmost;
                if let Some(ptr) = st.native_window {
                    native_window::set_topmost(ptr, st.topmost);
                }
            }
            PinBtn::MenuOpacity(i) => {
                st.menu = None;
                st.opacity = [1.0f32, 0.8, 0.6, 0.4][i];
                if let Some(ptr) = st.native_window {
                    native_window::set_alpha(ptr, st.opacity as f64);
                }
            }
            PinBtn::MenuAnnotate => {
                st.menu = None;
                st.picking = false;
                st.annotating = true;
                st.active_tool = None;
            }
            PinBtn::MenuPick => {
                st.menu = None;
                st.annotating = false;
                st.picking = true;
            }
            PinBtn::MenuThrough => {
                st.menu = None;
                st.through = true;
                if let Some(ptr) = st.native_window {
                    native_window::set_ignores_mouse(ptr, true);
                }
                st.notify_toast("已开启鼠标穿透 · Alt+P 恢复");
            }
            PinBtn::MenuClose => {
                st.menu = None;
                st.send(&PinToMain::Closed {
                    label: st.label.clone(),
                });
                quit = true;
            }
        }
    }
    if let Some(msg) = outbound {
        shared.borrow().send(&msg);
    }
    let _ = window;
    notify_pin(shared, cx);
    if quit {
        cx.quit();
    }
}

fn paint_pin_draft(window: &mut Window, bounds: Bounds<gpui::Pixels>, st: &PinState, a: &Annotation) {
    let win_w = bounds.size.width.as_f32().max(1.0);
    let win_h = bounds.size.height.as_f32().max(1.0);
    let sx = win_w / st.base_w as f32;
    let sy = win_h / st.base_h as f32;
    let origin = bounds.origin;
    let pt = |x: f64, y: f64| point(origin.x + px(x as f32 * sx), origin.y + px(y as f32 * sy));
    let color = rgba(
        ((a.color[0] as u32) << 24)
            | ((a.color[1] as u32) << 16)
            | ((a.color[2] as u32) << 8)
            | ((a.alpha().clamp(0.0, 1.0) * 255.0) as u32),
    );
    let width = (a.effective_stroke() * sx).max(1.0);
    match a.tool {
        Tool::Pen | Tool::Highlighter => {
            if a.points.len() >= 2 {
                let mut pb = gpui::PathBuilder::stroke(px(width));
                pb.move_to(pt(a.points[0].0, a.points[0].1));
                for &(x, y) in &a.points[1..] {
                    pb.line_to(pt(x, y));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
        Tool::Line => {
            let mut pb = gpui::PathBuilder::stroke(px(width));
            pb.move_to(pt(a.start.0, a.start.1));
            pb.line_to(pt(a.end.0, a.end.1));
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        Tool::Arrow => {
            let mut pb = gpui::PathBuilder::stroke(px(width));
            let p0 = pt(a.start.0, a.start.1);
            let p1 = pt(a.end.0, a.end.1);
            pb.move_to(p0);
            pb.line_to(p1);
            let dx = p1.x.as_f32() - p0.x.as_f32();
            let dy = p1.y.as_f32() - p0.y.as_f32();
            let angle = dy.atan2(dx);
            let head = 15.0 * sx;
            for sign in [-1.0f32, 1.0] {
                let ang = angle + sign * std::f32::consts::FRAC_PI_6;
                pb.move_to(p1);
                pb.line_to(point(p1.x + px(-head * ang.cos()), p1.y + px(-head * ang.sin())));
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        Tool::Rectangle => {
            let p0 = pt(a.start.0.min(a.end.0), a.start.1.min(a.end.1));
            let p1 = pt(a.start.0.max(a.end.0), a.start.1.max(a.end.1));
            let mut pb = gpui::PathBuilder::stroke(px(width));
            pb.move_to(p0);
            pb.line_to(point(p1.x, p0.y));
            pb.line_to(p1);
            pb.line_to(point(p0.x, p1.y));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        Tool::Ellipse => {
            let p0 = pt(a.start.0.min(a.end.0), a.start.1.min(a.end.1));
            let p1 = pt(a.start.0.max(a.end.0), a.start.1.max(a.end.1));
            let cx0 = (p0.x.as_f32() + p1.x.as_f32()) / 2.0;
            let cy0 = (p0.y.as_f32() + p1.y.as_f32()) / 2.0;
            let rx = (p1.x.as_f32() - p0.x.as_f32()) / 2.0;
            let ry = (p1.y.as_f32() - p0.y.as_f32()) / 2.0;
            if rx >= 0.5 && ry >= 0.5 {
                let mut pb = gpui::PathBuilder::stroke(px(width));
                for i in 0..=64 {
                    let t = i as f32 / 64.0 * std::f32::consts::TAU;
                    let q = point(px(cx0 + rx * t.cos()), px(cy0 + ry * t.sin()));
                    if i == 0 {
                        pb.move_to(q);
                    } else {
                        pb.line_to(q);
                    }
                }
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
        Tool::Mosaic | Tool::Blur | Tool::Text => {
            let p0 = pt(a.start.0.min(a.end.0), a.start.1.min(a.end.1));
            let p1 = pt(a.start.0.max(a.end.0), a.start.1.max(a.end.1));
            let b = Bounds {
                origin: p0,
                size: size(px((p1.x - p0.x).as_f32().max(2.0)), px((p1.y - p0.y).as_f32().max(2.0))),
            };
            window.paint_quad(fill(b, rgba(0x0a84ff40)));
            window.paint_quad(outline(b, color, gpui::BorderStyle::Solid));
        }
    }
}

fn paint_pin_canvas(bounds: Bounds<gpui::Pixels>, shared: &Rc<RefCell<PinState>>, window: &mut Window) {
    let st = shared.borrow();
    let full = Bounds {
        origin: bounds.origin,
        size: bounds.size,
    };
    let _ = window.paint_image(full, full, Corners::default(), st.image.clone(), 0, false);
    let win_w = bounds.size.width.as_f32().max(1.0);
    let win_h = bounds.size.height.as_f32().max(1.0);
    let sx = win_w / st.base_w as f32;
    let sy = win_h / st.base_h as f32;
    let editing_text = st.text_edit.as_ref().and_then(|e| e.edit_index);
    for (item_idx, item) in st.annotations.iter().enumerate() {
        if editing_text == Some(item_idx) {
            continue;
        }
        if let (Some(image), Some(layer)) = (&item.image, &item.layer) {
            let b = Bounds {
                origin: point(
                    bounds.origin.x + px(layer.x as f32 * sx),
                    bounds.origin.y + px(layer.y as f32 * sy),
                ),
                size: size(px(layer.width as f32 * sx), px(layer.height as f32 * sy)),
            };
            let _ = window.paint_image(b, b, Corners::default(), image.clone(), 0, false);
        }
    }
    if let Some(draft) = &st.draft {
        paint_pin_draft(window, bounds, &st, draft);
    }
    if let Some(tf) = pin_edit_frame(&st, win_w, win_h) {
        crate::toolbar::paint_text_frame(window, bounds.origin, &tf);
    }
}

impl Render for PinView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        let (win_w, win_h) = win_size(window);
        let shared_paint = shared.clone();
        let shared_input = shared.clone();
        let this = cx.entity();
        let focus = self.focus.clone();
        let focus_paint = focus.clone();
        let canvas_el = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, window, cx| {
                register_pin_listeners(window, &shared_input, &focus_paint);
                window.handle_input(
                    &focus_paint,
                    ElementInputHandler::new(bounds, this.clone()),
                    cx,
                );
                paint_pin_canvas(bounds, &shared_paint, window);
            },
        )
        .size_full();

        let mut root = div().size_full().relative().child(canvas_el);
        let st = shared.borrow();
        // 工具栏 / 文字编辑 / 菜单 / 徽标 / 提示
        let win_w = 0.0f32;
        let _ = win_w;
        if st.annotating {
            let boxes = toolbar_layout(&st, win_w, win_h);
            let pw = boxes.iter().map(|b| b.x + b.w).fold(0.0f32, f32::max) + 8.0;
            let ph = 74.0f32;
            root = root.child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .top(px(4.0))
                    .w(px(pw))
                    .h(px(ph))
                    .bg(rgba(0xFCFCFDEB))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(rgba(0x00000014)),
            );
            for b in &boxes {
                let is_swatch = b.swatch.is_some();
                let mut el = div()
                    .absolute()
                    .left(px(b.x))
                    .top(px(b.y))
                    .w(px(b.w))
                    .h(px(b.h))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1();
                if b.primary {
                    el = el.bg(rgb(0x007AFF));
                } else if b.active {
                    el = el.bg(rgb(0x007AFF));
                }
                if let Some(c) = b.swatch {
                    let inner = div()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(999.0))
                        .bg(rgb(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32));
                    el = el.child(inner);
                } else if let Some(icon) = b.icon {
                    let color = if b.active || b.primary { rgb(0xFFFFFF) } else { rgb(0x3A3A3C) };
                    el = el.child(crate::icons::icon(icon, 16.0, color));
                    if !b.label.is_empty() {
                        el = el.child(div().text_size(px(12.0)).text_color(color).child(b.label.clone()));
                    }
                } else if !is_swatch && !b.label.is_empty() {
                    let color = if b.active { rgb(0xFFFFFF) } else { rgb(0x3A3A3C) };
                    el = el.child(div().text_size(px(11.5)).text_color(color).child(b.label.clone()));
                }
                root = root.child(el);
            }
        }
        if let Some(edit) = &st.text_edit {
            let (rwin_w, rwin_h) = win_size(window);
            let base_w = st.base_w.max(1) as f32;
            let base_h = st.base_h.max(1) as f32;
            let x = edit.anchor.0 as f32 / base_w * rwin_w;
            let y = edit.anchor.1 as f32 / base_h * rwin_h;
            let mut text_engine = TextEngine::new();
            let style = edit.style;
            let factor = edit.scale.max(0.01);
            let (tw, th, pixels) = text_engine.rasterize(
                &edit.text,
                style.font_size * factor,
                style.font_family,
                style.bold,
                style.italic,
                style.color,
                style.opacity,
            );
            let (pixels, tw, th, dx, dy) = annotate::transform_text_bitmap(
                &pixels,
                tw,
                th,
                edit.rotation,
                edit.flip_h,
                edit.flip_v,
            );
            let image = Layer {
                x: 0.0,
                y: 0.0,
                width: tw,
                height: th,
                pixels,
            }
            .to_image();
            let w_logical = tw as f32 / factor;
            let h_logical = th as f32 / factor;
            root = root.child(
                div()
                    .absolute()
                    .left(px(x + dx as f32 / factor))
                    .top(px(y + dy as f32 / factor))
                    .child(
                        gpui::img(image)
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(px(w_logical))
                            .h(px(h_logical)),
                    ),
            );
        }
        if let Some((mx, my, mw, mh, boxes)) = menu_layout(&st, win_w, win_h) {
            root = root.child(
                div()
                    .absolute()
                    .left(px(mx))
                    .top(px(my))
                    .w(px(mw))
                    .h(px(mh))
                    .bg(rgba(0xFCFCFDEB))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(rgba(0x00000014)),
            );
            root = root.child(
                div()
                    .absolute()
                    .left(px(mx + 10.0))
                    .top(px(my + 92.0))
                    .text_color(rgb(0x6E6E73))
                    .text_size(px(11.0))
                    .child("不透明度"),
            );
            for b in &boxes {
                if b.w <= 0.0 {
                    continue;
                }
                let color = if b.active { rgb(0xFFFFFF) } else { rgb(0x1C1C1E) };
                let mut el = div()
                    .absolute()
                    .left(px(b.x))
                    .top(px(b.y))
                    .w(px(b.w))
                    .h(px(b.h))
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .text_color(color)
                    .text_size(px(12.0));
                if b.active {
                    el = el.bg(rgb(0x007AFF));
                }
                if let Some(icon) = b.icon {
                    if b.btn_is_menu_item() {
                        el = el.px(px(8.0)).justify_start().child(crate::icons::icon(icon, 14.0, color));
                    } else {
                        el = el.child(crate::icons::icon(icon, 14.0, color));
                    }
                }
                if !b.label.is_empty() {
                    el = el.child(b.label.clone());
                }
                root = root.child(el);
            }
        }
        if st.through {
            root = root.child(
                div()
                    .absolute()
                    .left(px(8.0))
                    .top(px(8.0))
                    .bg(rgb(0x1c1c1e))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.0))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .child("穿透中 · Alt+P 恢复"),
            );
        } else if st.picking {
            root = root.child(
                div()
                    .absolute()
                    .left(px(8.0))
                    .top(px(8.0))
                    .bg(rgb(0x1c1c1e))
                    .text_color(rgb(0xffffff))
                    .text_size(px(12.0))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .child("取色模式 · 单击复制 HEX · Esc 退出"),
            );
        }
        if let Some((msg, at)) = &st.toast {
            if now_ms().saturating_sub(*at) < 2500 {
                root = root.child(
                    div()
                        .absolute()
                        .bottom(px(10.0))
                        .left(px(0.0))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .bg(rgb(0x1c1c1e))
                                .text_color(rgb(0xffffff))
                                .text_size(px(12.0))
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .child(msg.clone()),
                        ),
                );
            }
        }
        if !st.annotating && !st.picking && st.menu.is_none() {
            root = root.child(
                div()
                    .absolute()
                    .left(px(win_w - 12.0))
                    .top(px(win_h - 12.0))
                    .w(px(10.0))
                    .h(px(10.0))
                    .bg(rgba(0xffffff40))
                    .rounded_sm(),
            );
        }
        let (frame_win_w, frame_win_h) = win_size(window);
        if let Some(tf) = pin_edit_frame(&st, frame_win_w, frame_win_h) {
            let mk = |p: (f64, f64), sym: &str, round: bool| -> gpui::AnyElement {
                let mut el = div()
                    .absolute()
                    .left(px(p.0 as f32 - 10.0))
                    .top(px(p.1 as f32 - 10.0))
                    .w(px(20.0))
                    .h(px(20.0))
                    .bg(rgb(0xFFFFFF))
                    .border_1()
                    .border_color(rgb(0x007AFF))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(rgb(0x007AFF))
                    .child(sym.to_string());
                if round {
                    el = el.rounded(px(10.0));
                } else {
                    el = el.rounded(px(5.0));
                }
                el.into_any_element()
            };
            root = root
                .child(mk(tf.knob, "↻", true))
                .child(mk(tf.flip_h_pos, "⇋", false));
        }
        drop(st);
        let shared_caret = self.shared.clone();
        root = root.child(
            canvas(
                move |bounds, _window, _cx| bounds,
                move |bounds, _prepaint, window, _cx| {
                    paint_pin_caret(bounds, &shared_caret, window);
                },
            )
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .size_full(),
        );
        let _ = &mut **cx;
        root
    }
}

fn register_pin_listeners(window: &mut Window, shared: &Rc<RefCell<PinState>>, focus: &FocusHandle) {
    let shared_down = shared.clone();
    let focus_down = focus.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        window.focus(&focus_down, cx);
        handle_pin_mouse_down(&shared_down, event, window, cx);
    });
    let shared_move = shared.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        handle_pin_mouse_move(&shared_move, event, window, cx);
    });
    let shared_up = shared.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        handle_pin_mouse_up(&shared_up, event, window, cx);
    });
    let shared_scroll = shared.clone();
    window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        handle_pin_scroll(&shared_scroll, event, window, cx);
    });
    let shared_key = shared.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble {
            handle_pin_key(&shared_key, event, window, cx);
        }
    });
}

/// 滚轮缩放目标：按物理像素执行旧版上下限，返回新的逻辑窗口尺寸。
/// 已到下限继续缩小时返回 None，避免被系统最小尺寸反向抬大。
fn pin_zoom_size(
    win_w: f32,
    win_h: f32,
    factor: f32,
    scale: f32,
) -> Option<(f32, f32)> {
    let scale = scale.max(0.01);
    let min_phys_w = 120.0 * scale;
    let min_phys_h = 40.0 * scale;
    let max_phys = 8000.0f32;
    let cur_w = (win_w * scale).max(1.0);
    let cur_h = (win_h * scale).max(1.0);
    let target_w = (cur_w * factor).round();
    let target_h = (cur_h * factor).round();
    if factor < 1.0 && (target_w < min_phys_w || target_h < min_phys_h) {
        return None;
    }
    let w = target_w.clamp(min_phys_w, max_phys) / scale;
    let h = target_h.clamp(min_phys_h, max_phys) / scale;
    Some((w.max(1.0), h.max(1.0)))
}

#[cfg(target_os = "macos")]
fn macos_frame(ptr: *mut objc2::runtime::AnyObject) -> (f64, f64, f64, f64) {
    use objc2::msg_send;
    use objc2_foundation::NSRect;
    // SAFETY: ptr 来自存活窗口，frame 读取为同步调用
    unsafe {
        let r: NSRect = msg_send![ptr, frame];
        (r.origin.x, r.origin.y, r.size.width, r.size.height)
    }
}

#[cfg(target_os = "macos")]
fn macos_set_frame(
    ptr: *mut objc2::runtime::AnyObject,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) {
    use objc2::msg_send;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    // SAFETY: ptr 来自存活窗口；坐标沿用 AppKit frame 坐标系
    unsafe {
        let rect = NSRect {
            origin: NSPoint { x, y },
            size: NSSize { width, height },
        };
        let _: () = msg_send![ptr, setFrame: rect display: Bool::new(true)];
    }
}

/// 调整窗口尺寸并把中心保持原位；随后同步宿主记录的贴图坐标。
fn pin_resize_centered(
    shared: &Rc<RefCell<PinState>>,
    window: &mut Window,
    new_w: f32,
    new_h: f32,
    cx: &mut App,
) {
    let mut forced_pos: Option<(i32, i32)> = None;
    #[cfg(target_os = "macos")]
    {
        // GPUI 的 Window::resize 是异步投递的，这里同步设置 frame 才能读到新尺寸并保持中心
        let ptr = shared.borrow().native_window;
        if let Some(ptr) = ptr {
            let (ox, oy, ow, oh) = macos_frame(ptr);
            let center_x = ox + ow / 2.0;
            let center_y = oy + oh / 2.0;
            let nw = new_w as f64;
            let nh = new_h as f64;
            macos_set_frame(ptr, center_x - nw / 2.0, center_y - nh / 2.0, nw, nh);
        }
        window.resize(size(px(new_w), px(new_h)));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let (ptr, old_x, old_y, old_w, old_h) = {
            let st = shared.borrow();
            let (win_w, win_h) = win_size(window);
            let sc = st.scale.max(0.01) as f64;
            (
                st.native_window,
                st.x as f64,
                st.y as f64,
                win_w as f64 * sc,
                win_h as f64 * sc,
            )
        };
        let sc = shared.borrow().scale.max(0.01) as f64;
        let nw_px = (new_w as f64 * sc).round().max(40.0) as u32;
        let nh_px = (new_h as f64 * sc).round().max(40.0) as u32;
        let center_x = old_x + old_w / 2.0;
        let center_y = old_y + old_h / 2.0;
        let nx = (center_x - nw_px as f64 / 2.0).round() as i32;
        let ny = (center_y - nh_px as f64 / 2.0).round() as i32;
        if let Some(ptr) = ptr {
            native_window::set_frame(ptr, nx, ny, nw_px, nh_px);
            forced_pos = Some((nx, ny));
        } else {
            window.resize(size(px(new_w), px(new_h)));
        }
    }
    let mut outbound = None;
    {
        let mut st = shared.borrow_mut();
        let (x, y) = if let Some((nx, ny)) = forced_pos {
            (nx, ny)
        } else {
            let bounds = window.bounds();
            (
                (bounds.origin.x.as_f32() * st.scale).round() as i32,
                (bounds.origin.y.as_f32() * st.scale).round() as i32,
            )
        };
        if x != st.x || y != st.y {
            st.x = x;
            st.y = y;
            outbound = Some(PinToMain::Position { x, y });
        }
    }
    if let Some(msg) = outbound {
        shared.borrow().send(&msg);
    }
    notify_pin(shared, cx);
}

fn handle_pin_scroll(
    shared: &Rc<RefCell<PinState>>,
    event: &gpui::ScrollEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let delta_y = match event.delta {
        gpui::ScrollDelta::Pixels(p) => p.y.as_f32(),
        gpui::ScrollDelta::Lines(p) => p.y,
    };
    if delta_y == 0.0 {
        return;
    }
    let mods = event.modifiers;
    let mut new_size: Option<(f32, f32)> = None;
    let mut opacity_changed = false;
    {
        let mut st = shared.borrow_mut();
        if st.text_edit.is_some() || st.annotating || st.picking || st.menu.is_some() {
            return;
        }
        if mods.control {
            let step = if delta_y > 0.0 { -0.1 } else { 0.1 };
            let next = ((st.opacity + step).clamp(0.1, 1.0) * 100.0).round() / 100.0;
            if (next - st.opacity).abs() > 0.001 {
                st.opacity = next;
                if let Some(ptr) = st.native_window {
                    native_window::set_alpha(ptr, st.opacity as f64);
                }
                opacity_changed = true;
            }
        } else {
            let factor = if delta_y > 0.0 { 0.92 } else { 1.08 };
            let (win_w, win_h) = win_size(window);
            new_size = pin_zoom_size(win_w, win_h, factor, st.scale);
        }
    }
    if let Some((nw, nh)) = new_size {
        pin_resize_centered(shared, window, nw, nh, cx);
    } else if opacity_changed {
        notify_pin(shared, cx);
    }
}

fn win_size(window: &Window) -> (f32, f32) {
    let sz = window.viewport_size();
    (sz.width.as_f32().max(1.0), sz.height.as_f32().max(1.0))
}

fn pin_edit_frame(st: &PinState, win_w: f32, win_h: f32) -> Option<crate::text_edit::TextBoxFrame> {
    let edit = st.text_edit.as_ref()?;
    let base_w = st.base_w.max(1) as f32;
    let base_h = st.base_h.max(1) as f32;
    let x = edit.anchor.0 as f32 / base_w * win_w;
    let y = edit.anchor.1 as f32 / base_h * win_h;
    let mut eng = TextEngine::new();
    let (w, h) = edit.text_size(&mut eng);
    Some(crate::text_edit::TextBoxFrame::new(
        (x as f64, y as f64),
        (w as f64, h as f64),
        edit.rotation,
    ))
}

fn try_pin_text_box_mouse_down(
    st: &mut PinState,
    pos: (f32, f32),
    win_w: f32,
    win_h: f32,
    extend: bool,
) -> bool {
    let Some(tf) = pin_edit_frame(st, win_w, win_h) else {
        return false;
    };
    let factor = st.base_w.max(1) as f32 / win_w;
    if let Some(hit) = tf.hit(pos) {
        match hit {
            crate::text_edit::TextBoxHit::Rotate => {
                let start_angle =
                    (pos.1 as f64 - tf.center.1).atan2(pos.0 as f64 - tf.center.0);
                let rotation = st.text_edit.as_ref().map(|e| e.rotation).unwrap_or(0.0);
                st.text_rotate_drag = Some(crate::toolbar::TextRotateDrag {
                    idx: None,
                    center: tf.center,
                    start_angle,
                    start_rotation: rotation,
                    start_pointer: (pos.0 as f64, pos.1 as f64),
                    moved: false,
                    before: None,
                });
                return true;
            }
            crate::text_edit::TextBoxHit::FlipH => {
                st.toggle_edit_flip(true);
                return true;
            }
            crate::text_edit::TextBoxHit::Corner(corner) => {
                let size_phys = (tf.width * factor as f64, tf.height * factor as f64);
                let (anchor, font, rotation) = {
                    let Some(edit) = st.text_edit.as_ref() else {
                        return false;
                    };
                    (edit.anchor, edit.style.font_size, edit.rotation)
                };
                let fixed =
                    crate::text_edit::text_box_corner_world(anchor, size_phys, corner, rotation);
                let diag = size_phys.0.hypot(size_phys.1).max(1.0);
                st.text_box_drag = Some(TextBoxDrag {
                    idx: None,
                    corner,
                    fixed,
                    start_diag: diag,
                    start_font: font,
                    min_font: 6.0,
                    max_font: 400.0,
                    edit_scale: factor,
                    before: None,
                });
                return true;
            }
        }
    }
    if tf.contains(pos) {
        if let Some(edit) = st.text_edit.as_ref() {
            let lx = tf.center.0 - tf.width / 2.0;
            let ly = tf.center.1 - tf.height / 2.0;
            st.edit_drag = Some(crate::toolbar::TextEditDrag {
                start_pointer: (pos.0 as f64, pos.1 as f64),
                start_anchor: edit.anchor,
                local: (pos.0 - lx as f32, pos.1 - ly as f32),
                extend,
                moved: false,
            });
            return true;
        }
    }
    false
}

fn paint_pin_caret(bounds: Bounds<gpui::Pixels>, shared: &Rc<RefCell<PinState>>, window: &mut Window) {
    use gpui::PathBuilder;
    let st = shared.borrow();
    let Some(edit) = st.text_edit.as_ref() else {
        return;
    };
    let mut eng = TextEngine::new();
    let (cx, cy, _, ch) = edit.caret_rect_at(&mut eng, edit.cursor);
    let (bw, bh) = edit.text_size(&mut eng);
    let win_w = bounds.size.width.as_f32().max(1.0);
    let win_h = bounds.size.height.as_f32().max(1.0);
    let x = edit.anchor.0 as f32 / st.base_w.max(1) as f32 * win_w;
    let y = edit.anchor.1 as f32 / st.base_h.max(1) as f32 * win_h;
    let size = (bw as f64, bh as f64);
    let p0 = crate::text_edit::transform_text_local(
        (cx as f64, cy as f64 + 1.0),
        size,
        edit.rotation,
        edit.flip_h,
        edit.flip_v,
    );
    let p1 = crate::text_edit::transform_text_local(
        (cx as f64, cy as f64 + ch as f64 - 1.0),
        size,
        edit.rotation,
        edit.flip_h,
        edit.flip_v,
    );
    let a = point(
        bounds.origin.x + px(x + p0.0 as f32),
        bounds.origin.y + px(y + p0.1 as f32),
    );
    let b = point(
        bounds.origin.x + px(x + p1.0 as f32),
        bounds.origin.y + px(y + p1.1 as f32),
    );
    let mut pb = PathBuilder::stroke(px(1.5));
    pb.move_to(a);
    pb.line_to(b);
    let alpha = (edit.style.opacity.clamp(0.05, 1.0) * 255.0).round() as u32;
    let color = rgba(
        ((edit.style.color[0] as u32) << 24)
            | ((edit.style.color[1] as u32) << 16)
            | ((edit.style.color[2] as u32) << 8)
            | alpha,
    );
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn handle_pin_mouse_down(
    shared: &Rc<RefCell<PinState>>,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let pos = (event.position.x.as_f32(), event.position.y.as_f32());
    let (win_w, win_h) = win_size(window);
    let mut action: Option<PinBtn> = None;
    let mut pick_hex: Option<String> = None;
    let mut quit = false;
    let mut start_move = false;
    let mut began_resize = false;
    {
        let mut st = shared.borrow_mut();
        if event.button == MouseButton::Right {
            if !st.annotating && !st.picking {
                st.menu = Some(pos);
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        if let Some((_, _, _, _, boxes)) = menu_layout(&st, win_w, win_h) {
            let hit = boxes.into_iter().find(|b| {
                pos.0 >= b.x && pos.1 >= b.y && pos.0 <= b.x + b.w && pos.1 <= b.y + b.h
            });
            if let Some(b) = hit {
                action = Some(b.btn);
            } else {
                st.menu = None;
            }
        } else if st.annotating {
            let boxes = toolbar_layout(&st, win_w, win_h);
            let hit = boxes.into_iter().find(|b| {
                pos.0 >= b.x && pos.1 >= b.y && pos.0 <= b.x + b.w && pos.1 <= b.y + b.h
            });
            if let Some(b) = hit {
                action = Some(b.btn);
            } else if try_pin_text_box_mouse_down(
                &mut st,
                pos,
                win_w,
                win_h,
                event.modifiers.shift,
            ) {
                // 已开始文字控制框操作（旋转/翻转/缩放/编辑中拖动或待定光标）
            } else if st.text_edit.is_some() {
                st.finish_text_edit();
            } else {
                let c = st.content_pixel(pos, (win_w, win_h));
                if let Some(tool) = st.active_tool {
                    let factor = st.base_w as f32 / win_w;
                    if tool == Tool::Text {
                        let now = now_ms();
                        let double = now.saturating_sub(st.last_click_ms) < 400;
                        st.last_click_ms = now;
                        let reedited = double
                            && st
                                .hit_annotation(c)
                                .map(|hit| st.begin_text_reedit(hit, factor))
                                .unwrap_or(false);
                        if !reedited {
                            st.begin_text_edit(c, factor);
                        }
                    } else {
                        let mut ps = st.style;
                        ps.stroke_width *= factor;
                        ps.font_size *= factor;
                        let mut a = Annotation::new(tool, c, &ps);
                        a.end = c;
                        st.draft = Some(a);
                    }
                }
            }
        } else if st.picking {
            let c = st.content_pixel(pos, (win_w, win_h));
            let rgb = st.sample_base(c.0, c.1);
            let hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
            pick_hex = Some(hex.clone());
            st.notify_toast(format!("已复制 {hex}"));
        } else {
            // 右下角缩放
            if pos.0 >= win_w - 16.0 && pos.1 >= win_h - 16.0 {
                st.resizing = Some((win_w, win_h));
                began_resize = true;
            } else {
                let now = now_ms();
                if now.saturating_sub(st.last_click_ms) < 400 {
                    st.send(&PinToMain::Closed {
                        label: st.label.clone(),
                    });
                    quit = true;
                } else {
                    st.last_click_ms = now;
                    start_move = true;
                }
            }
        }
    }
    if let Some(hex) = pick_hex {
        cx.write_to_clipboard(ClipboardItem::new_string(hex));
    }
    if let Some(btn) = action {
        execute_pin_btn(shared, btn, window, cx);
    }
    if start_move && !began_resize {
        #[cfg(target_os = "windows")]
        {
            // GPUI 0.3.0 的 Windows 后端没有实现 start_window_move，这里手动跟踪拖动
            let ptr = shared.borrow().native_window;
            if let Some(ptr) = ptr {
                if let (Some((cur_x, cur_y)), Some((wx, wy))) =
                    (native_window::cursor_pos(), native_window::window_origin(ptr))
                {
                    shared.borrow_mut().moving = Some((cur_x, cur_y, wx, wy));
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        window.start_window_move();
    }
    notify_pin(shared, cx);
    if quit {
        cx.quit();
    }
}

fn handle_pin_mouse_move(
    shared: &Rc<RefCell<PinState>>,
    event: &MouseMoveEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let pos = (event.position.x.as_f32(), event.position.y.as_f32());
    let (win_w, win_h) = win_size(window);
    #[cfg(target_os = "windows")]
    {
        let mut st = shared.borrow_mut();
        if let Some((cx0, cy0, wx0, wy0)) = st.moving {
            if let (Some((cur_x, cur_y)), Some(ptr)) =
                (native_window::cursor_pos(), st.native_window)
            {
                let nx = wx0 + (cur_x - cx0);
                let ny = wy0 + (cur_y - cy0);
                if nx != st.x || ny != st.y {
                    st.x = nx;
                    st.y = ny;
                    drop(st);
                    native_window::move_window_to(ptr, nx, ny);
                    notify_pin(shared, cx);
                }
            }
            return;
        }
    }
    let new_size = {
        let mut st = shared.borrow_mut();
        let c = st.content_pixel(pos, (win_w, win_h));
        let factor_move = st.base_w.max(1) as f64 / win_w as f64;
        if let Some(drag) = st.text_rotate_drag.clone() {
            let p = (pos.0 as f64, pos.1 as f64);
            let moved = drag.moved
                || (p.0 - drag.start_pointer.0).hypot(p.1 - drag.start_pointer.1) > 3.0;
            if moved {
                let angle = (p.1 - drag.center.1).atan2(p.0 - drag.center.0);
                let rotation = drag.start_rotation + (angle - drag.start_angle).to_degrees();
                if let Some(edit) = st.text_edit.as_mut() {
                    edit.rotation = rotation.rem_euclid(360.0);
                }
                if let Some(d) = st.text_rotate_drag.as_mut() {
                    d.moved = true;
                }
            }
            None
        } else if let Some(drag) = st.edit_drag.clone() {
            let p = (pos.0 as f64, pos.1 as f64);
            let moved = drag.moved
                || (p.0 - drag.start_pointer.0).hypot(p.1 - drag.start_pointer.1) > 3.0;
            if moved {
                let dx = (p.0 - drag.start_pointer.0) * factor_move;
                let dy = (p.1 - drag.start_pointer.1) * factor_move;
                if let Some(edit) = st.text_edit.as_mut() {
                    edit.anchor = (drag.start_anchor.0 + dx, drag.start_anchor.1 + dy);
                }
                if let Some(d) = st.edit_drag.as_mut() {
                    d.moved = true;
                }
            }
            None
        } else if st.text_box_drag.is_some() {
            let base_w = st.base_w.max(1) as f64;
            let base_h = st.base_h.max(1) as f64;
            let pb = (
                pos.0 as f64 * base_w / win_w as f64,
                pos.1 as f64 * base_h / win_h as f64,
            );
            let drag = st.text_box_drag.clone().unwrap();
            let ratio = crate::text_edit::text_box_scale(drag.fixed, pb, drag.start_diag) as f32;
            let font = (drag.start_font * ratio).clamp(drag.min_font, drag.max_font);
            let PinState {
                text_edit, engine, ..
            } = &mut *st;
            if let Some(edit) = text_edit.as_mut() {
                let rotation = edit.rotation;
                let (lw, lh) = edit.measure_with_font(engine, font);
                let size_phys = (
                    lw as f64 * drag.edit_scale as f64,
                    lh as f64 * drag.edit_scale as f64,
                );
                edit.style.font_size = font;
                edit.anchor = crate::text_edit::text_box_resize_anchor(
                    drag.fixed,
                    drag.corner,
                    size_phys,
                    rotation,
                );
            }
            None
        } else if let Some(draft) = st.draft.as_mut() {
            draft.end = c;
            if matches!(draft.tool, Tool::Pen | Tool::Highlighter) {
                if let Some(&(lx, ly)) = draft.points.last() {
                    if (lx - c.0).hypot(ly - c.1) > 1.0 {
                        draft.points.push(c);
                    }
                }
            }
            None
        } else if st.resizing.is_some() {
            // shortcut: 贴近右下角的指针即新尺寸，不做抓取偏移与最小逻辑宽高换算
            Some((pos.0.max(60.0), pos.1.max(40.0)))
        } else {
            None
        }
    };
    if let Some((nw, nh)) = new_size {
        window.resize(size(px(nw), px(nh)));
    }
    notify_pin(shared, cx);
}

fn handle_pin_mouse_up(
    shared: &Rc<RefCell<PinState>>,
    event: &MouseUpEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let _ = event;
    let mut outbound = None;
    {
        let mut st = shared.borrow_mut();
        #[cfg(target_os = "windows")]
        let skip_bounds_sync = if let Some((_, _, wx0, wy0)) = st.moving.take() {
            if st.x != wx0 || st.y != wy0 {
                outbound = Some(PinToMain::Position { x: st.x, y: st.y });
            }
            true
        } else {
            false
        };
        #[cfg(not(target_os = "windows"))]
        let skip_bounds_sync = false;
        if st.resizing.take().is_some() {}
        if let Some(drag) = st.text_rotate_drag.take() {
            if !drag.moved {
                if let Some(edit) = st.text_edit.as_mut() {
                    edit.rotation = (drag.start_rotation + 90.0).rem_euclid(360.0);
                }
            }
        }
        if let Some(drag) = st.edit_drag.take() {
            if !drag.moved {
                let PinState {
                    text_edit, engine, ..
                } = &mut *st;
                let click_local = {
                    let Some(edit) = text_edit.as_ref() else {
                        return;
                    };
                    let (bw, bh) = edit.text_size(engine);
                    let r = edit.rotation.to_radians();
                    let (sn, cs) = (r.sin(), r.cos());
                    let cx = bw as f64 / 2.0;
                    let cy = bh as f64 / 2.0;
                    let dx = drag.local.0 as f64 - cx;
                    let dy = drag.local.1 as f64 - cy;
                    let mut ux = dx * cs + dy * sn;
                    let mut uy = -dx * sn + dy * cs;
                    if edit.flip_h {
                        ux = -ux;
                    }
                    if edit.flip_v {
                        uy = -uy;
                    }
                    (cx + ux, cy + uy)
                };
                if let Some(edit) = text_edit.as_mut() {
                    edit.place_cursor_from_point(
                        engine,
                        click_local.0 as f32,
                        click_local.1 as f32,
                        drag.extend,
                    );
                }
            }
        }
        st.text_box_drag = None;
        if let Some(mut draft) = st.draft.take() {
            let commit = if matches!(draft.tool, Tool::Pen | Tool::Highlighter) {
                if draft.points.len() == 1 {
                    draft.points.push(draft.end);
                }
                draft.points.len() >= 2
            } else {
                (draft.end.0 - draft.start.0).abs() >= 2.0
                    || (draft.end.1 - draft.start.1).abs() >= 2.0
            };
            if commit {
                st.add_annotation(draft);
            }
        }
        if !skip_bounds_sync {
            let bounds = window.bounds();
            let x = (bounds.origin.x.as_f32() * st.scale).round() as i32;
            let y = (bounds.origin.y.as_f32() * st.scale).round() as i32;
            if x != st.x || y != st.y {
                st.x = x;
                st.y = y;
                outbound = Some(PinToMain::Position { x, y });
            }
        }
    }
    if let Some(msg) = outbound {
        shared.borrow().send(&msg);
    }
    notify_pin(shared, cx);
}

fn handle_pin_key(shared: &Rc<RefCell<PinState>>, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    let key = event.keystroke.key.to_ascii_lowercase();
    let mods = event.keystroke.modifiers;
    let modifier = mods.control || mods.platform;
    let mut outbound: Option<PinToMain> = None;
    let mut quit = false;
    let mut new_logical_size: Option<(f32, f32)> = None;
    {
        let mut st = shared.borrow_mut();
        if st.text_edit.is_some() {
            let mods_k = crate::text_edit::KeyMods {
                shift: mods.shift,
                ctrl: mods.control,
                platform: mods.platform,
                alt: mods.alt,
            };
            let clipboard = if (mods.control || mods.platform) && key == "v" {
                cx.read_from_clipboard().and_then(|item| item.text())
            } else {
                None
            };
            let outcome = match st.text_edit.as_mut() {
                Some(edit) => crate::text_edit::on_key(edit, &key, mods_k, clipboard.as_deref()),
                None => crate::text_edit::KeyOutcome::Unhandled,
            };
            match outcome {
                crate::text_edit::KeyOutcome::Commit => st.finish_text_edit(),
                crate::text_edit::KeyOutcome::Cancel => {
                    st.text_edit = None;
                    st.text_box_drag = None;
                    st.text_rotate_drag = None;
                    st.edit_drag = None;
                }
                crate::text_edit::KeyOutcome::Copy(s) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(s));
                }
                crate::text_edit::KeyOutcome::Cut(s) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(s));
                }
                crate::text_edit::KeyOutcome::Changed | crate::text_edit::KeyOutcome::Unhandled => {}
            }
            drop(st);
            notify_pin(shared, cx);
            return;
        }
        if key == "escape" || key == "esc" {
            if st.menu.is_some() {
                st.menu = None;
            } else if st.annotating || st.picking || st.active_tool.is_some() {
                st.commit_annotations();
                st.annotating = false;
                st.picking = false;
                st.active_tool = None;
            } else {
                st.send(&PinToMain::Closed {
                    label: st.label.clone(),
                });
                quit = true;
            }
        } else if modifier && key == "z" {
            if mods.shift {
                st.redo();
            } else {
                st.undo();
            }
        } else if modifier && key == "y" {
            st.redo();
        } else if mods.alt {
            // Alt 组合交给全局 Alt+P 恢复穿透
        } else if st.annotating && key == "space" {
            st.commit_annotations();
            st.annotating = false;
            st.active_tool = None;
        } else if !st.annotating && !st.picking && st.menu.is_none() {
            match key.as_str() {
                "1" => {
                    st.transform_pixels(false, true, false, false);
                    new_logical_size =
                        Some((st.base_w as f32 / st.scale, st.base_h as f32 / st.scale));
                }
                "2" => {
                    st.transform_pixels(true, false, false, false);
                    new_logical_size =
                        Some((st.base_w as f32 / st.scale, st.base_h as f32 / st.scale));
                }
                "3" => st.transform_pixels(false, false, true, false),
                "4" => st.transform_pixels(false, false, false, true),
                "space" => {
                    st.menu = None;
                    st.active_tool = None;
                    st.annotating = true;
                }
                _ => {}
            }
        }
        if quit {
            let label = st.label.clone();
            outbound = Some(PinToMain::Closed { label });
        }
    }
    if let Some((w, h)) = new_logical_size {
        window.resize(size(px(w), px(h)));
    }
    if let Some(msg) = outbound {
        shared.borrow().send(&msg);
    }
    notify_pin(shared, cx);
    if quit {
        cx.quit();
    }
}

impl PinView {
    /// 文字编辑区域在窗口逻辑坐标中的左上角
    fn edit_origin(st: &PinState, edit: &crate::toolbar::TextEdit, win_w: f32, win_h: f32) -> (f32, f32) {
        (
            edit.anchor.0 as f32 / st.base_w.max(1) as f32 * win_w,
            edit.anchor.1 as f32 / st.base_h.max(1) as f32 * win_h,
        )
    }
}

impl EntityInputHandler for PinView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let st = self.shared.borrow();
        let edit = st.text_edit.as_ref()?;
        Some(edit.text_for_range(range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let st = self.shared.borrow();
        let edit = st.text_edit.as_ref()?;
        let (range, reversed) = edit.utf16_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let st = self.shared.borrow();
        st.text_edit.as_ref()?.marked.clone()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.shared.borrow_mut().text_edit.as_mut() {
            edit.marked = None;
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.shared.borrow_mut().text_edit.as_mut() {
            edit.replace(range_utf16, text, None);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.shared.borrow_mut().text_edit.as_mut() {
            edit.replace(range_utf16, new_text, new_selected_range);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<gpui::Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<gpui::Pixels>> {
        let (win_w, win_h) = win_size(window);
        let st = self.shared.borrow();
        let edit = st.text_edit.as_ref()?;
        let (lx, ly) = Self::edit_origin(&st, edit, win_w, win_h);
        let mut engine = TextEngine::new();
        let rect = edit.range_rect(&mut engine, range_utf16);
        let (bw, bh) = edit.text_size(&mut engine);
        let center = crate::text_edit::transform_text_local(
            (
                rect.0 as f64 + rect.2 as f64 / 2.0,
                rect.1 as f64 + rect.3 as f64 / 2.0,
            ),
            (bw as f64, bh as f64),
            edit.rotation,
            edit.flip_h,
            edit.flip_v,
        );
        Some(Bounds {
            origin: point(
                element_bounds.origin.x + px(lx + center.0 as f32 - rect.2 / 2.0),
                element_bounds.origin.y + px(ly + center.1 as f32 - rect.3 / 2.0),
            ),
            size: size(px(rect.2), px(rect.3)),
        })
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let (win_w, win_h) = win_size(window);
        let st = self.shared.borrow();
        let edit = st.text_edit.as_ref()?;
        let (lx, ly) = Self::edit_origin(&st, edit, win_w, win_h);
        let mut engine = TextEngine::new();
        let rx = point.x.as_f32() - lx;
        let ry = point.y.as_f32() - ly;
        let (bw, bh) = edit.text_size(&mut engine);
        let r = edit.rotation.to_radians();
        let (sn, cs) = (r.sin(), r.cos());
        let cx = bw as f64 / 2.0;
        let cy = bh as f64 / 2.0;
        let dx = rx as f64 - cx;
        let dy = ry as f64 - cy;
        let mut ux = dx * cs + dy * sn;
        let mut uy = -dx * sn + dy * cs;
        if edit.flip_h {
            ux = -ux;
        }
        if edit.flip_v {
            uy = -uy;
        }
        Some(edit.point_to_utf16(
            &mut engine,
            (cx + ux) as f32,
            (cy + uy) as f32,
        ))
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.shared.borrow_mut().text_edit.as_mut() {
            let len = edit.utf16_len();
            edit.selection_anchor = range_utf16.start.min(len);
            edit.cursor = range_utf16.end.min(len);
        }
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let st = self.shared.borrow();
        Some(st.text_edit.as_ref()?.utf16_len())
    }
}

enum Incoming {
    Msg(MainToPin),
    Closed,
}

pub fn run(args: Vec<String>) {
    // 参数：pin <label> <image_path> <x> <y> <w> <h> <temp_dir> <scale>
    let label = args.get(2).cloned().unwrap_or_else(|| "pin".to_string());
    let image_path = args.get(3).cloned().unwrap_or_default();
    let x: i32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(100);
    let y: i32 = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(100);
    let width: u32 = args.get(6).and_then(|s| s.parse().ok()).unwrap_or(200);
    let height: u32 = args.get(7).and_then(|s| s.parse().ok()).unwrap_or(200);
    let temp_dir = PathBuf::from(args.get(8).cloned().unwrap_or_else(|| ".".to_string()));
    let scale: f32 = args
        .get(9)
        .and_then(|s| s.parse::<f64>().ok())
        .map(|s| s.max(0.5) as f32)
        .unwrap_or(1.0);

    let loaded = image::open(&image_path).map(|img| img.to_rgba8());
    let Ok(rgba) = loaded else {
        eprintln!("[gpui-pin] 无法读取贴图图片: {image_path}");
        return;
    };
    let (img_w, img_h) = rgba.dimensions();
    if img_w == 0 || img_h == 0 {
        return;
    }
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let render_img = image::RgbaImage::from_raw(img_w, img_h, bgra.clone())
        .unwrap_or_else(|| image::RgbaImage::new(1, 1));
    let render_img = std::sync::Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(
        vec![image::Frame::new(render_img)],
    )));
    let state = Rc::new(RefCell::new(PinState {
        label: label.clone(),
        temp_dir,
        scale,
        x,
        y,
        base_w: img_w,
        base_h: img_h,
        base_pixels: bgra,
        image: render_img,
        opacity: 1.0,
        topmost: true,
        through: false,
        annotating: false,
        picking: false,
        active_tool: None,
        style: Style::default(),
        annotations: Vec::new(),
        undo_ops: Vec::new(),
        undone: Vec::new(),
        draft: None,
        text_edit: None,
        text_box_drag: None,
        text_rotate_drag: None,
        edit_drag: None,
        menu: None,
        toast: None,
        hidden: false,
        resizing: None,
        moving: None,
        engine: TextEngine::new(),
        last_click_ms: 0,
        writer: Mutex::new(BufWriter::new(std::io::stdout())),
        pin_view: None,
        native_window: None,
    }));

    let (tx, rx) = smol::channel::unbounded::<Incoming>();
    let label_clone = label.clone();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        loop {
            match read_msg::<MainToPin>(&mut reader) {
                Ok(Some(msg)) => {
                    if tx.send_blocking(Incoming::Msg(msg)).is_err() {
                        break;
                    }
                }
                _ => {
                    let _ = tx.send_blocking(Incoming::Closed);
                    break;
                }
            }
        }
        let _ = label_clone;
    });

    let logical_w = width as f32 / scale;
    let logical_h = height as f32 / scale;
    let logical_x = x as f32 / scale;
    let logical_y = y as f32 / scale;

    application().run(move |cx: &mut App| {
        cx.spawn(async move |cx| {
            let bounds = WindowBounds::Windowed(Bounds {
                origin: point(px(logical_x), px(logical_y)),
                size: size(px(logical_w), px(logical_h)),
            });
            let options = WindowOptions {
                window_bounds: Some(bounds),
                titlebar: None,
                focus: true,
                show: true,
                kind: WindowKind::Normal,
                is_movable: true,
                app_owns_titlebar_drag: true,
                is_resizable: true,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let state_window = state.clone();
            let opened = cx
                .open_window(options, move |window, cx| {
                    let st_for_cfg = state_window.clone();
                    configure_pin_window(window, &mut st_for_cfg.borrow_mut());
                    let view = cx.new(|cx| PinView::new(state_window.clone(), cx));
                    state_window.borrow_mut().pin_view = Some(view.clone());
                    let fh = view.read(cx).focus.clone();
                    window.focus(&fh, cx);
                    view
                })
                .await;
            if opened.is_err() {
                return;
            }
            while let Ok(incoming) = rx.recv().await {
                let st = state.clone();
                let closed = matches!(incoming, Incoming::Closed);
                cx.update(move |cx| match incoming {
                    Incoming::Msg(msg) => match msg {
                        MainToPin::SetVisible { visible } => {
                            let mut s = st.borrow_mut();
                            s.hidden = !visible;
                            if let Some(ptr) = s.native_window {
                                native_window::set_visible(ptr, visible, s.topmost);
                            }
                            let _ = cx;
                        }
                        MainToPin::ReleaseThrough => {
                            let mut s = st.borrow_mut();
                            s.through = false;
                            if let Some(ptr) = s.native_window {
                                native_window::set_ignores_mouse(ptr, false);
                            }
                            s.notify_toast("已恢复鼠标操作");
                            if let Some(view) = s.pin_view.clone() {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToPin::Shutdown => cx.quit(),
                    },
                    Incoming::Closed => cx.quit(),
                });
                if closed {
                    break;
                }
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(c: [u8; 4]) -> Vec<u8> {
        c.to_vec()
    }

    #[test]
    fn rotate_cw_swaps_dimensions_and_maps_corner() {
        // 2x1: [A][B] 顺时针 -> 1x2: [A] 上 / [B] 下
        let mut p = [px([1, 0, 0, 255]), px([2, 0, 0, 255])].concat();
        let (mut w, mut h) = (2u32, 1u32);
        transform_bgra(&mut p, &mut w, &mut h, true, false, false, false);
        assert_eq!((w, h), (1, 2));
        assert_eq!(&p[0..4], &[1, 0, 0, 255]);
        assert_eq!(&p[4..8], &[2, 0, 0, 255]);
    }

    #[test]
    fn flip_horizontal_reverses_columns() {
        let mut p = [px([1, 0, 0, 255]), px([2, 0, 0, 255])].concat();
        let (mut w, mut h) = (2u32, 1u32);
        transform_bgra(&mut p, &mut w, &mut h, false, false, true, false);
        assert_eq!((w, h), (2, 1));
        assert_eq!(&p[0..4], &[2, 0, 0, 255]);
        assert_eq!(&p[4..8], &[1, 0, 0, 255]);
    }

    #[test]
    fn toolbar_layout_places_six_tools_on_first_row() {
        let dir = std::env::temp_dir();
        let st = PinState {
            label: "pin-test".into(),
            temp_dir: dir,
            scale: 1.0,
            x: 0,
            y: 0,
            base_w: 1,
            base_h: 1,
            base_pixels: vec![0; 4],
            image: std::sync::Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
                image::Frame::new(image::RgbaImage::new(1, 1)),
            ]))),
            opacity: 1.0,
            topmost: true,
            through: false,
            annotating: true,
            picking: false,
            active_tool: None,
            style: Style::default(),
            annotations: Vec::new(),
            undo_ops: Vec::new(),
            undone: Vec::new(),
            draft: None,
            text_edit: None,
            text_box_drag: None,
            text_rotate_drag: None,
            edit_drag: None,
            menu: None,
            toast: None,
            hidden: false,
            resizing: None,
            moving: None,
            engine: TextEngine::new(),
            last_click_ms: 0,
            writer: Mutex::new(BufWriter::new(std::io::stdout())),
            pin_view: None,
            native_window: None,
        };
        let boxes = toolbar_layout(&st, 800.0, 600.0);
        let tools: Vec<_> = boxes
            .iter()
            .filter(|b| matches!(b.btn, PinBtn::Tool(_)))
            .collect();
        assert_eq!(tools.len(), 6);
        assert!(boxes.iter().any(|b| matches!(b.btn, PinBtn::Done)));
    }

    #[test]
    fn pin_zoom_size_matches_legacy_limits_and_centering_delta() {
        // 2x 屏：400x200 逻辑 = 800x400 物理；放大 1.08
        let (w, h) = pin_zoom_size(400.0, 200.0, 1.08, 2.0).unwrap();
        assert!((w - 432.0).abs() < 0.01);
        assert!((h - 216.0).abs() < 0.01);
        // 中心不变时左上角位移 = (旧尺寸 - 新尺寸) / 2
        assert!(((w - 400.0) / 2.0 - 16.0).abs() < 0.01);
        // 到达最小逻辑尺寸 120x40 后继续缩小不再变化
        assert!(pin_zoom_size(120.0, 40.0, 0.92, 2.0).is_none());
        assert!(pin_zoom_size(120.0, 40.0, 0.92, 1.0).is_none());
        // 已低于最小值时放大仍回到合法范围
        let (w, h) = pin_zoom_size(100.0, 30.0, 1.08, 1.0).unwrap();
        assert!((w - 120.0).abs() < 0.01);
        assert!((h - 40.0).abs() < 0.01);
    }
}
