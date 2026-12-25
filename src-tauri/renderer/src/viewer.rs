use gpui::{
    canvas, div, point, prelude::*, px, rgb, rgba, size, App, Bounds, Context, Corners,
    DispatchPhase, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PinchEvent, Render, RenderImage, ScrollDelta, ScrollEvent,
    TitlebarOptions, Window, WindowAppearance, WindowBounds, WindowKind, WindowOptions,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

const TOOLBAR_H: f32 = 36.0;
const MIN_ZOOM_FLOOR: f64 = 0.05;
const MAX_ZOOM: f64 = 16.0;
const ZOOM_STEP: f64 = 1.25;
/// 单张转正后 RGBA 的解码内存上限（256 MiB）
const MAX_RGBA_BYTES: u64 = 256 * 1024 * 1024;
/// 保守的 2D 纹理边长上限；设备上限更小时需按平台查询后再拒（见规格 S2.4）
const MAX_TEXTURE_EDGE: u32 = 16384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
    Fit,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    ZoomOut,
    ZoomIn,
    Fit,
}

#[derive(Clone, Debug)]
struct Geometry {
    img_w: f64,
    img_h: f64,
    dpi: f64,
    canvas_w: f64,
    canvas_h: f64,
    mode: ViewMode,
    manual_zoom: f64,
    center: (f64, f64),
}

impl Geometry {
    fn new(img_w: u32, img_h: u32, dpi: f32) -> Self {
        let img_w = img_w.max(1) as f64;
        let img_h = img_h.max(1) as f64;
        Self {
            img_w,
            img_h,
            dpi: (dpi as f64).max(0.1),
            canvas_w: 1.0,
            canvas_h: 1.0,
            mode: ViewMode::Fit,
            manual_zoom: 1.0,
            center: (img_w / 2.0, img_h / 2.0),
        }
    }

    fn update_canvas(&mut self, w: f64, h: f64, dpi: f64) {
        self.canvas_w = w.max(1.0);
        self.canvas_h = h.max(1.0);
        self.dpi = dpi.max(0.1);
        if self.mode == ViewMode::Fit {
            self.center = (self.img_w / 2.0, self.img_h / 2.0);
        } else {
            let z = self.zoom();
            self.center = self.clamp_center(self.center, z);
        }
    }

    /// 物理屏幕像素 / 图像像素；小图不自动放大
    fn fit_zoom(&self) -> f64 {
        let cw = self.canvas_w * self.dpi;
        let ch = self.canvas_h * self.dpi;
        (cw / self.img_w)
            .min(ch / self.img_h)
            .min(1.0)
            .max(1e-6)
    }

    fn zoom(&self) -> f64 {
        if self.mode == ViewMode::Fit {
            self.fit_zoom()
        } else {
            self.manual_zoom
        }
    }

    fn min_zoom(&self) -> f64 {
        self.fit_zoom().min(MIN_ZOOM_FLOOR)
    }

    fn clamp_zoom(&self, z: f64) -> f64 {
        z.clamp(self.min_zoom(), MAX_ZOOM)
    }

    fn clamp_center(&self, c: (f64, f64), zoom: f64) -> (f64, f64) {
        let half_w = (self.canvas_w * self.dpi) / (2.0 * zoom);
        let half_h = (self.canvas_h * self.dpi) / (2.0 * zoom);
        let x = if self.img_w <= half_w * 2.0 {
            self.img_w / 2.0
        } else {
            c.0.clamp(half_w, self.img_w - half_w)
        };
        let y = if self.img_h <= half_h * 2.0 {
            self.img_h / 2.0
        } else {
            c.1.clamp(half_h, self.img_h - half_h)
        };
        (x, y)
    }

    fn set_zoom_anchored(&mut self, target: f64, anchor: (f64, f64)) {
        let old = self.zoom();
        let z = self.clamp_zoom(target);
        let ax = (anchor.0 - self.canvas_w / 2.0) * self.dpi;
        let ay = (anchor.1 - self.canvas_h / 2.0) * self.dpi;
        let ix = self.center.0 + ax / old;
        let iy = self.center.1 + ay / old;
        let nc = (ix - ax / z, iy - ay / z);
        self.mode = ViewMode::Manual;
        self.manual_zoom = z;
        self.center = self.clamp_center(nc, z);
    }

    fn zoom_by(&mut self, factor: f64, anchor: Option<(f64, f64)>) {
        let anchor = anchor.unwrap_or((self.canvas_w / 2.0, self.canvas_h / 2.0));
        let target = self.zoom() * factor;
        if (self.clamp_zoom(target) - self.zoom()).abs() < 1e-9 {
            return;
        }
        self.set_zoom_anchored(target, anchor);
    }

    fn fit(&mut self) {
        self.mode = ViewMode::Fit;
        self.center = (self.img_w / 2.0, self.img_h / 2.0);
    }

    fn show_actual(&mut self) {
        self.set_zoom_anchored(1.0, (self.canvas_w / 2.0, self.canvas_h / 2.0));
    }

    fn toggle_actual(&mut self, anchor: (f64, f64)) {
        if self.mode == ViewMode::Fit {
            self.set_zoom_anchored(1.0, anchor);
        } else {
            self.fit();
        }
    }

    fn pan_by(&mut self, dx_logical: f64, dy_logical: f64) {
        let z = self.zoom();
        let c = (
            self.center.0 - dx_logical * self.dpi / z,
            self.center.1 - dy_logical * self.dpi / z,
        );
        self.center = self.clamp_center(c, z);
    }

    /// 画布内相对坐标 (x, y, w, h)，单位逻辑像素
    fn image_rect(&self) -> (f64, f64, f64, f64) {
        let z = self.zoom();
        let w = self.img_w * z / self.dpi;
        let h = self.img_h * z / self.dpi;
        let left = self.canvas_w / 2.0 - self.center.0 * z / self.dpi;
        let top = self.canvas_h / 2.0 - self.center.1 * z / self.dpi;
        (left, top, w, h)
    }

    fn image_contains(&self, p: (f64, f64)) -> bool {
        let (x, y, w, h) = self.image_rect();
        p.0 >= x && p.0 <= x + w && p.1 >= y && p.1 <= y + h
    }

    fn at_min(&self) -> bool {
        self.zoom() <= self.min_zoom() + 1e-9
    }

    fn at_max(&self) -> bool {
        self.zoom() >= MAX_ZOOM - 1e-9
    }

    fn percent(&self) -> f32 {
        (self.zoom() * 100.0) as f32
    }
}

#[derive(Clone, Copy)]
struct ToolbarBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

fn contains(r: ToolbarBox, p: (f32, f32)) -> bool {
    p.0 >= r.x && p.1 >= r.y && p.0 <= r.x + r.w && p.1 <= r.y + r.h
}

struct ToolbarLayout {
    minus: ToolbarBox,
    plus: ToolbarBox,
    fit: ToolbarBox,
    percent: ToolbarBox,
}

/// 工具条内局部坐标（原点为工具条左上角）
fn toolbar_layout(win_w: f32) -> ToolbarLayout {
    let y = 4.0f32;
    let h = 28.0f32;
    let btn = 28.0f32;
    let gap = 6.0f32;
    let pct_w = 64.0f32;
    let fit_w = 84.0f32;
    let right = (win_w - 12.0).max(0.0);
    let fit_x = right - fit_w;
    let plus_x = fit_x - gap - btn;
    let pct_x = plus_x - gap - pct_w;
    let minus_x = pct_x - gap - btn;
    ToolbarLayout {
        minus: ToolbarBox { x: minus_x, y, w: btn, h },
        plus: ToolbarBox { x: plus_x, y, w: btn, h },
        fit: ToolbarBox { x: fit_x, y, w: fit_w, h },
        percent: ToolbarBox { x: pct_x, y, w: pct_w, h },
    }
}

fn close_button_rect(win_w: f32, win_h: f32) -> ToolbarBox {
    ToolbarBox {
        x: win_w / 2.0 - 44.0,
        y: win_h / 2.0 + 34.0,
        w: 88.0,
        h: 30.0,
    }
}

struct ViewerState {
    file_name: String,
    image: Option<(Arc<RenderImage>, u32, u32)>,
    geometry: Geometry,
    error: Option<String>,
    dragging: Option<((f64, f64), Geometry)>,
    focus: Option<Control>,
    dpi: f64,
    view: Option<Entity<ViewerView>>,
}

impl ViewerState {
    fn control_disabled(&self, control: Control) -> bool {
        if self.image.is_none() || self.error.is_some() {
            return true;
        }
        match control {
            Control::ZoomOut => self.geometry.at_min(),
            Control::ZoomIn => self.geometry.at_max(),
            Control::Fit => self.geometry.mode == ViewMode::Fit,
        }
    }

    fn enabled_controls(&self) -> Vec<Control> {
        [Control::ZoomOut, Control::ZoomIn, Control::Fit]
            .into_iter()
            .filter(|c| !self.control_disabled(*c))
            .collect()
    }

    fn apply(&mut self, control: Control) {
        if self.control_disabled(control) {
            return;
        }
        match control {
            Control::ZoomOut => self.geometry.zoom_by(1.0 / ZOOM_STEP, None),
            Control::ZoomIn => self.geometry.zoom_by(ZOOM_STEP, None),
            Control::Fit => self.geometry.fit(),
        }
    }
}

struct ViewerView {
    shared: Rc<RefCell<ViewerState>>,
    focus: FocusHandle,
}

fn win_size(window: &Window) -> (f32, f32) {
    let sz = window.viewport_size();
    (sz.width.as_f32().max(1.0), sz.height.as_f32().max(1.0))
}

fn notify_view(shared: &Rc<RefCell<ViewerState>>, cx: &mut App) {
    let view = shared.borrow().view.clone();
    if let Some(view) = view {
        view.update(cx, |_, cx| cx.notify());
    }
}

fn handle_mouse_down(
    shared: &Rc<RefCell<ViewerState>>,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    if event.button != MouseButton::Left {
        return;
    }
    let (win_w, win_h) = win_size(window);
    let pos = (event.position.x.as_f32(), event.position.y.as_f32());
    let toolbar_top = win_h - TOOLBAR_H;
    let mut quit = false;
    {
        let mut st = shared.borrow_mut();
        if let Some(err) = &st.error {
            let _ = err;
            let close = close_button_rect(win_w, win_h);
            if contains(close, pos) {
                quit = true;
            }
        } else if pos.1 >= toolbar_top {
            let layout = toolbar_layout(win_w);
            let local = (pos.0, pos.1 - toolbar_top);
            if contains(layout.minus, local) {
                st.apply(Control::ZoomOut);
            } else if contains(layout.plus, local) {
                st.apply(Control::ZoomIn);
            } else if contains(layout.fit, local) {
                st.apply(Control::Fit);
            }
        } else if st.image.is_some() {
            if event.click_count >= 2 {
                let anchor = (pos.0 as f64, pos.1 as f64);
                st.geometry.toggle_actual(anchor);
            } else {
                st.dragging = Some(((pos.0 as f64, pos.1 as f64), st.geometry.clone()));
            }
        }
    }
    if quit {
        window.remove_window();
        return;
    }
    notify_view(shared, cx);
}

fn handle_mouse_move(
    shared: &Rc<RefCell<ViewerState>>,
    event: &MouseMoveEvent,
    cx: &mut App,
) {
    let pos = (event.position.x.as_f32() as f64, event.position.y.as_f32() as f64);
    let mut changed = false;
    {
        let mut st = shared.borrow_mut();
        if let Some((start, start_geom)) = st.dragging.clone() {
            let mut g = start_geom;
            g.pan_by(pos.0 - start.0, pos.1 - start.1);
            st.geometry = g;
            changed = true;
        }
    }
    if changed {
        notify_view(shared, cx);
    }
}

fn handle_mouse_up(shared: &Rc<RefCell<ViewerState>>, cx: &mut App) {
    let had = shared.borrow_mut().dragging.take().is_some();
    if had {
        notify_view(shared, cx);
    }
}

fn zoom_anchor(st: &ViewerState, pos: (f64, f64)) -> Option<(f64, f64)> {
    if st.geometry.image_contains(pos) {
        Some(pos)
    } else {
        None
    }
}

fn handle_scroll(
    shared: &Rc<RefCell<ViewerState>>,
    event: &ScrollEvent,
    cx: &mut App,
) {
    let delta_y = match event.delta {
        ScrollDelta::Pixels(p) => p.y.as_f32() as f64,
        ScrollDelta::Lines(p) => p.y as f64 * 40.0,
    };
    if delta_y == 0.0 {
        return;
    }
    let pos = (event.position.x.as_f32() as f64, event.position.y.as_f32() as f64);
    let mut changed = false;
    {
        let mut st = shared.borrow_mut();
        if st.image.is_none() || st.error.is_some() {
            return;
        }
        let anchor = zoom_anchor(&st, pos);
        let factor = (-delta_y * 0.0025).exp().clamp(0.5, 2.0);
        let before = st.geometry.zoom();
        st.geometry.zoom_by(factor, anchor);
        changed = (st.geometry.zoom() - before).abs() > 1e-9;
    }
    if changed {
        notify_view(shared, cx);
    }
}

fn handle_pinch(shared: &Rc<RefCell<ViewerState>>, event: &PinchEvent, cx: &mut App) {
    if event.delta == 0.0 {
        return;
    }
    let pos = (event.position.x.as_f32() as f64, event.position.y.as_f32() as f64);
    let mut changed = false;
    {
        let mut st = shared.borrow_mut();
        if st.image.is_none() || st.error.is_some() {
            return;
        }
        let anchor = zoom_anchor(&st, pos);
        let factor = (1.0 + event.delta as f64).max(0.1);
        let before = st.geometry.zoom();
        st.geometry.zoom_by(factor, anchor);
        changed = (st.geometry.zoom() - before).abs() > 1e-9;
    }
    if changed {
        notify_view(shared, cx);
    }
}

fn handle_key(
    shared: &Rc<RefCell<ViewerState>>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let key = event.keystroke.key.to_ascii_lowercase();
    let mods = event.keystroke.modifiers;
    let modifier = mods.control || mods.platform;
    let mut quit = false;
    let mut changed = false;
    {
        let mut st = shared.borrow_mut();
        if key == "escape" || key == "esc" {
            quit = true;
        } else if st.error.is_some() {
            if key == "enter" || key == "space" {
                quit = true;
            }
        } else if modifier {
            match key.as_str() {
                "0" => {
                    if st.image.is_some() {
                        st.geometry.fit();
                        changed = true;
                    }
                }
                "1" => {
                    if st.image.is_some() {
                        st.geometry.show_actual();
                        changed = true;
                    }
                }
                "+" | "=" => {
                    st.apply(Control::ZoomIn);
                    changed = true;
                }
                "-" => {
                    st.apply(Control::ZoomOut);
                    changed = true;
                }
                _ => {}
            }
        } else if key == "tab" {
            let enabled = st.enabled_controls();
            if !enabled.is_empty() {
                let cur = st
                    .focus
                    .and_then(|f| enabled.iter().position(|c| *c == f));
                let next = match (cur, mods.shift) {
                    (Some(i), false) => (i + 1) % enabled.len(),
                    (Some(i), true) => (i + enabled.len() - 1) % enabled.len(),
                    (None, false) => 0,
                    (None, true) => enabled.len() - 1,
                };
                st.focus = Some(enabled[next]);
                changed = true;
            }
        } else if key == "enter" || key == "space" || key == "return" {
            if let Some(ctrl) = st.focus {
                st.apply(ctrl);
                changed = true;
            }
        } else if key == "+" || key == "=" {
            st.apply(Control::ZoomIn);
            changed = true;
        } else if key == "-" {
            st.apply(Control::ZoomOut);
            changed = true;
        }
    }
    if quit {
        window.remove_window();
        return;
    }
    if changed {
        notify_view(shared, cx);
    }
}

fn register_listeners(
    window: &mut Window,
    shared: &Rc<RefCell<ViewerState>>,
    focus: &FocusHandle,
) {
    let shared_down = shared.clone();
    let focus_down = focus.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        window.focus(&focus_down, cx);
        handle_mouse_down(&shared_down, event, window, cx);
    });
    let shared_move = shared.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        handle_mouse_move(&shared_move, event, cx);
    });
    let shared_up = shared.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        handle_mouse_up(&shared_up, cx);
    });
    let shared_scroll = shared.clone();
    window.on_mouse_event(move |event: &ScrollEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        handle_scroll(&shared_scroll, event, cx);
    });
    let shared_pinch = shared.clone();
    window.on_mouse_event(move |event: &PinchEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        handle_pinch(&shared_pinch, event, cx);
    });
    let shared_key = shared.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Bubble {
            handle_key(&shared_key, event, window, cx);
        }
    });
}

fn paint_canvas(bounds: Bounds<gpui::Pixels>, shared: &Rc<RefCell<ViewerState>>, window: &mut Window) {
    let st = shared.borrow();
    if let Some((image, _, _)) = &st.image {
        let (x, y, w, h) = st.geometry.image_rect();
        let dest = Bounds {
            origin: point(
                bounds.origin.x + px(x as f32),
                bounds.origin.y + px(y as f32),
            ),
            size: size(px(w.max(1.0) as f32), px(h.max(1.0) as f32)),
        };
        let _ = window.paint_image(bounds, dest, Corners::default(), image.clone(), 0, false);
    }
}

fn render_control_button(
    layout_box: ToolbarBox,
    label: &str,
    enabled: bool,
    focused: bool,
    fg: gpui::Rgba,
    disabled_fg: gpui::Rgba,
    accent: gpui::Rgba,
    font_size: f32,
) -> gpui::AnyElement {
    let mut el = div()
        .absolute()
        .left(px(layout_box.x))
        .top(px(layout_box.y))
        .w(px(layout_box.w))
        .h(px(layout_box.h))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(font_size))
        .text_color(if enabled { fg } else { disabled_fg })
        .child(label.to_string());
    if focused && enabled {
        el = el.border_2().border_color(accent);
    }
    el.into_any_element()
}

impl Render for ViewerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        let (win_w, win_h) = win_size(window);
        let dpi = window.scale_factor() as f64;
        {
            let mut st = shared.borrow_mut();
            st.dpi = dpi;
            let canvas_h = (win_h - TOOLBAR_H).max(1.0) as f64;
            st.geometry.update_canvas(win_w as f64, canvas_h, dpi);
            // 按钮被禁用后焦点落到仍在启用的控件上，找不到则清除
            if let Some(f) = st.focus {
                if st.control_disabled(f) {
                    let next = st.enabled_controls().first().copied();
                    st.focus = next;
                }
            }
        }
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let (canvas_bg, bar_bg, fg, secondary, disabled_fg, hairline) = if dark {
            (
                rgb(0x1C1C1E),
                rgb(0x2C2C2E),
                rgb(0xF2F2F7),
                rgb(0x98989D),
                rgb(0x636366),
                rgba(0xFFFFFF1F),
            )
        } else {
            (
                rgb(0xF2F2F7),
                rgb(0xFFFFFF),
                rgb(0x1C1C1E),
                rgb(0x6E6E73),
                rgb(0xC7C7CC),
                rgba(0x00000014),
            )
        };
        let accent = rgb(0x007AFF);

        let shared_paint = shared.clone();
        let shared_input = shared.clone();
        let focus = self.focus.clone();
        let canvas_el = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, window, _cx| {
                register_listeners(window, &shared_input, &focus);
                paint_canvas(bounds, &shared_paint, window);
            },
        )
        .size_full();

        let st = shared.borrow();
        let mut canvas_area = div().flex_1().relative().overflow_hidden().child(canvas_el);
        if let Some(err) = &st.error {
            canvas_area = canvas_area.child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w_full()
                    .h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_color(fg)
                    .child(
                        div()
                            .text_size(px(15.0))
                            .child("无法预览此图片".to_string()),
                    )
                    .child(
                        div()
                            .mt(px(6.0))
                            .text_size(px(12.5))
                            .text_color(secondary)
                            .child(err.clone()),
                    ),
            );
            let close = close_button_rect(win_w, win_h);
            canvas_area = canvas_area.child(
                div()
                    .absolute()
                    .left(px(close.x))
                    .top(px(close.y))
                    .w(px(close.w))
                    .h(px(close.h))
                    .rounded(px(7.0))
                    .bg(accent)
                    .text_color(rgb(0xFFFFFF))
                    .text_size(px(13.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("关闭".to_string()),
            );
        }

        let layout = toolbar_layout(win_w);
        let dims = if st.image.is_some() {
            format!(
                "{} × {}",
                st.geometry.img_w.round() as i64, st.geometry.img_h.round() as i64
            )
        } else {
            String::new()
        };
        let pct = format!("{:.0}%", st.geometry.percent());
        let mut toolbar = div()
            .relative()
            .h(px(TOOLBAR_H))
            .w_full()
            .bg(bar_bg)
            .border_t_1()
            .border_color(hairline)
            .child(
                div()
                    .absolute()
                    .left(px(12.0))
                    .top(px(0.0))
                    .h(px(TOOLBAR_H))
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(secondary)
                    .child(dims),
            );
        let minus_enabled = !st.control_disabled(Control::ZoomOut);
        let plus_enabled = !st.control_disabled(Control::ZoomIn);
        let fit_enabled = !st.control_disabled(Control::Fit);
        let minus_focus = st.focus == Some(Control::ZoomOut);
        let plus_focus = st.focus == Some(Control::ZoomIn);
        let fit_focus = st.focus == Some(Control::Fit);
        drop(st);
        toolbar = toolbar
            .child(render_control_button(
                layout.minus,
                "−",
                minus_enabled,
                minus_focus,
                fg,
                disabled_fg,
                accent,
                15.0,
            ))
            .child(
                div()
                    .absolute()
                    .left(px(layout.percent.x))
                    .top(px(layout.percent.y))
                    .w(px(layout.percent.w))
                    .h(px(layout.percent.h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.5))
                    .text_color(secondary)
                    .child(pct),
            )
            .child(render_control_button(
                layout.plus,
                "+",
                plus_enabled,
                plus_focus,
                fg,
                disabled_fg,
                accent,
                15.0,
            ))
            .child(render_control_button(
                layout.fit,
                "适应窗口",
                fit_enabled,
                fit_focus,
                fg,
                disabled_fg,
                accent,
                12.5,
            ));

        let _ = &mut **cx;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(canvas_bg)
            .child(canvas_area)
            .child(toolbar)
    }
}

enum Loaded {
    Ok(u32, u32, Arc<RenderImage>),
    Err(String),
}

fn decode_error(e: image::ImageError) -> String {
    match e {
        image::ImageError::Unsupported(_) => "不支持该图片格式".to_string(),
        image::ImageError::Limits(_) => "图片过大，无法预览".to_string(),
        _ => "图片已损坏".to_string(),
    }
}

fn load_image(path: &std::path::Path) -> Loaded {
    use image::ImageDecoder;
    let map_io = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "文件不存在".to_string(),
        std::io::ErrorKind::PermissionDenied => "无权限读取".to_string(),
        _ => "无法读取文件".to_string(),
    };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Loaded::Err(map_io(e)),
    };
    if !meta.is_file() {
        return Loaded::Err("仅支持本地图片文件".to_string());
    }
    let reader = match image::ImageReader::open(path) {
        Ok(r) => r,
        Err(e) => return Loaded::Err(map_io(e)),
    };
    let reader = match reader.with_guessed_format() {
        Ok(r) => r,
        Err(_) => return Loaded::Err("图片已损坏".to_string()),
    };
    if reader.format().is_none() {
        return Loaded::Err("不支持该图片格式".to_string());
    }
    let mut decoder = match reader.into_decoder() {
        Ok(d) => d,
        Err(e) => return Loaded::Err(decode_error(e)),
    };
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Loaded::Err("图片已损坏".to_string());
    }
    let bytes = (w as u64)
        .checked_mul(h as u64)
        .and_then(|n| n.checked_mul(4));
    let Some(bytes) = bytes else {
        return Loaded::Err("图片过大，无法预览".to_string());
    };
    if bytes > MAX_RGBA_BYTES || w > MAX_TEXTURE_EDGE || h > MAX_TEXTURE_EDGE {
        return Loaded::Err("图片过大，无法预览".to_string());
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = match image::DynamicImage::from_decoder(decoder) {
        Ok(i) => i,
        Err(e) => return Loaded::Err(decode_error(e)),
    };
    img.apply_orientation(orientation);
    let rgba = img.to_rgba8();
    let (fw, fh) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for p in bgra.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    let Some(buf) = image::RgbaImage::from_raw(fw, fh, bgra) else {
        return Loaded::Err("图片已损坏".to_string());
    };
    let render = RenderImage::new(smallvec::SmallVec::from_vec(vec![image::Frame::new(buf)]));
    Loaded::Ok(fw, fh, Arc::new(render))
}

pub fn open(cx: &mut App, path: PathBuf) {
    open_impl(cx, path, false);
}

/// 以 100%（1 图像像素 = 1 物理像素）模式打开图片，适合长截图等需要放大细看的场景
pub fn open_actual(cx: &mut App, path: PathBuf) {
    open_impl(cx, path, true);
}

fn open_impl(cx: &mut App, path: PathBuf, start_actual: bool) {
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "图片预览".to_string());

    let (tx, rx) = smol::channel::unbounded::<Loaded>();
    let load_path = path.clone();
    std::thread::spawn(move || {
        let _ = tx.send_blocking(load_image(&load_path));
    });

    let state = Rc::new(RefCell::new(ViewerState {
        file_name: file_name.clone(),
        image: None,
        geometry: Geometry::new(1, 1, 1.0),
        error: None,
        dragging: None,
        focus: None,
        dpi: 1.0,
        view: None,
    }));

    let state_main = state.clone();
    cx.spawn(async move |cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(120.0), px(120.0)),
                size: size(px(900.0), px(640.0)),
            })),
            titlebar: Some(TitlebarOptions {
                title: Some(file_name.clone().into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: true,
            app_owns_titlebar_drag: false,
            ..Default::default()
        };
        let state_window = state_main.clone();
        let opened = cx
            .open_window(options, move |_window, cx| {
                let view = cx.new(|cx| ViewerView {
                    shared: state_window.clone(),
                    focus: cx.focus_handle(),
                });
                state_window.borrow_mut().view = Some(view.clone());
                view
            })
            .await;
        if opened.is_err() {
            return;
        }

        let state_loaded = state_main.clone();
        cx.spawn(async move |cx| {
            if let Ok(result) = rx.recv().await {
                let view = state_loaded.borrow().view.clone();
                let state = state_loaded.clone();
                let _ = cx.update(move |cx| {
                    {
                        let mut st = state.borrow_mut();
                        match result {
                            Loaded::Ok(w, h, image) => {
                                let dpi = st.dpi as f32;
                                let (cw, ch) = (st.geometry.canvas_w, st.geometry.canvas_h);
                                let mut g = Geometry::new(w, h, dpi);
                                g.update_canvas(cw, ch, dpi as f64);
                                if start_actual {
                                    g.show_actual();
                                }
                                st.geometry = g;
                                st.image = Some((image, w, h));
                                st.error = None;
                            }
                            Loaded::Err(msg) => {
                                st.image = None;
                                st.error = Some(msg);
                            }
                        }
                    }
                    if let Some(view) = view {
                        view.update(cx, |_, cx| cx.notify());
                    }
                });
            }
        })
        .detach();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geom(w: u32, h: u32, canvas_w: f64, canvas_h: f64, dpi: f64) -> Geometry {
        let mut g = Geometry::new(w, h, dpi as f32);
        g.update_canvas(canvas_w, canvas_h, dpi);
        g
    }

    #[test]
    fn fit_never_upscales_and_respects_dpi() {
        // 小图不放大
        let g = geom(100, 50, 800.0, 600.0, 2.0);
        assert!((g.fit_zoom() - 1.0).abs() < 1e-9);
        // 大图按物理像素适应画布：画布 400x300 逻辑、2x -> 800x600 物理
        let g = geom(4000, 1000, 400.0, 300.0, 2.0);
        assert!((g.fit_zoom() - 0.2).abs() < 1e-9);
        // 首次比例 f 不超过 1：适应后逻辑尺寸 400x100（= 800x200 物理像素）
        let (_, _, w, h) = g.image_rect();
        assert!((w - 400.0).abs() < 0.01);
        assert!((h - 100.0).abs() < 0.01);
    }

    #[test]
    fn anchored_zoom_keeps_pointer_image_point() {
        let mut g = geom(4000, 3000, 800.0, 600.0, 2.0);
        g.show_actual();
        let anchor = (600.0, 150.0);
        let before = g.image_rect();
        assert!(g.image_contains(anchor));
        let img_x = (anchor.0 - before.0) / before.2 * 4000.0;
        let img_y = (anchor.1 - before.1) / before.3 * 3000.0;
        g.zoom_by(1.25, Some(anchor));
        let after = g.image_rect();
        let after_x = (anchor.0 - after.0) / after.2 * 4000.0;
        let after_y = (anchor.1 - after.1) / after.3 * 3000.0;
        assert!((img_x - after_x).abs() < 1e-6);
        assert!((img_y - after_y).abs() < 1e-6);
    }

    #[test]
    fn zoom_limits_and_step_follow_spec() {
        let mut g = geom(4000, 3000, 800.0, 600.0, 2.0);
        // fit = min(1600/4000, 1200/3000) = 0.4
        assert!((g.fit_zoom() - 0.4).abs() < 1e-9);
        g.show_actual();
        assert!((g.zoom() - 1.0).abs() < 1e-9);
        g.zoom_by(1.25, None);
        assert!((g.zoom() - 1.25).abs() < 1e-9);
        g.zoom_by(1.0 / 1.25, None);
        assert!((g.zoom() - 1.0).abs() < 1e-9);
        for _ in 0..40 {
            g.zoom_by(1.25, None);
        }
        assert!(g.at_max());
        assert!((g.zoom() - 16.0).abs() < 1e-9);
        for _ in 0..80 {
            g.zoom_by(0.8, None);
        }
        assert!(g.at_min());
        // fit > 5% 时最小缩放到 5%
        assert!((g.zoom() - 0.05).abs() < 1e-9);
    }

    #[test]
    fn pan_clamps_without_blank_and_centers_short_axis() {
        let mut g = geom(1000, 1200, 800.0, 600.0, 2.0);
        g.show_actual();
        g.zoom_by(2.0, None); // 200%: 2000x2400 物理像素 -> 1000x1200 逻辑 px，两轴均大于画布
        let (_, _, w, h) = g.image_rect();
        assert!((w - 1000.0).abs() < 0.01);
        assert!((h - 1200.0).abs() < 0.01);
        g.pan_by(100000.0, 100000.0);
        let (x, y, _, _) = g.image_rect();
        assert!((x - 0.0).abs() < 0.01);
        assert!((y - 0.0).abs() < 0.01);
        g.pan_by(-100000.0, -100000.0);
        let (x2, y2, w2, h2) = g.image_rect();
        assert!((x2 + w2 - 800.0).abs() < 0.01);
        assert!((y2 + h2 - 600.0).abs() < 0.01);
        // 高度短于画布时该轴居中
        let mut g2 = geom(1000, 200, 800.0, 600.0, 2.0);
        g2.show_actual();
        g2.pan_by(0.0, 500.0);
        let (_, y3, _, h3) = g2.image_rect();
        assert!((y3 - (600.0 - h3) / 2.0).abs() < 0.01);
    }

    #[test]
    fn double_click_toggles_between_fit_and_100_percent() {
        let mut g = geom(2000, 1000, 800.0, 600.0, 2.0);
        let anchor = (500.0, 200.0);
        let before = g.image_rect();
        let img_x = (anchor.0 - before.0) / before.2 * 2000.0;
        g.toggle_actual(anchor);
        assert_eq!(g.mode, ViewMode::Manual);
        assert!((g.zoom() - 1.0).abs() < 1e-9);
        let after = g.image_rect();
        let after_x = (anchor.0 - after.0) / after.2 * 2000.0;
        assert!((img_x - after_x).abs() < 1e-6);
        // 再次双击回到适应
        g.toggle_actual(anchor);
        assert_eq!(g.mode, ViewMode::Fit);
        assert!((g.zoom() - g.fit_zoom()).abs() < 1e-9);
    }

    #[test]
    fn tool_buttons_hit_layout_and_disabled_rules() {
        let layout = toolbar_layout(900.0);
        assert!(contains(layout.minus, (layout.minus.x + 1.0, layout.minus.y + 1.0)));
        assert!(contains(layout.fit, (layout.fit.x + layout.fit.w - 1.0, layout.fit.y + 1.0)));
        let mut st = ViewerState {
            file_name: "a".into(),
            image: Some((
                Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
                    image::Frame::new(image::RgbaImage::new(1, 1)),
                ]))),
                1,
                1,
            )),
            geometry: geom(2000, 1000, 800.0, 600.0, 2.0),
            error: None,
            dragging: None,
            focus: None,
            dpi: 2.0,
            view: None,
        };
        // Fit 模式下「适应窗口」禁用，放大可用；到达上限后放大禁用
        assert!(st.control_disabled(Control::Fit));
        assert!(!st.control_disabled(Control::ZoomIn));
        for _ in 0..40 {
            st.apply(Control::ZoomIn);
        }
        assert!(st.control_disabled(Control::ZoomIn));
        assert!(!st.control_disabled(Control::Fit));
        st.apply(Control::Fit);
        assert_eq!(st.geometry.mode, ViewMode::Fit);
    }

    #[test]
    fn error_messages_cover_missing_and_directory() {
        let missing = std::path::Path::new("/nonexistent/definitely-missing-file.png");
        match load_image(missing) {
            Loaded::Err(msg) => assert_eq!(msg, "文件不存在"),
            _ => panic!("missing file should fail"),
        }
        match load_image(std::path::Path::new("/tmp")) {
            Loaded::Err(msg) => assert_eq!(msg, "仅支持本地图片文件"),
            _ => panic!("directory should fail"),
        }
    }
}
