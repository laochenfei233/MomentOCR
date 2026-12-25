mod annotate;
mod icons;
mod main_window;
mod native_window;
mod pin;
mod scroll;
mod text;
mod text_edit;
mod toolbar;
mod viewer;

use gpui::{
    canvas, div, fill, outline, point, prelude::*, px, rgb, rgba, size, App, Bounds,
    ClipboardItem, Context, Corners, DispatchPhase, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Render, RenderImage, SharedString, UTF16Selection, Window,
    WindowBounds, WindowKind, WindowOptions,
};
use gpui_platform::application;
use annotate::SourceTile;
use overlay_proto::{
    read_msg, write_msg, Action, FrameShm, MainToRenderer, Mode, MonitorFrame, Rect,
    RendererToMain, SessionId,
};
use toolbar::{Btn, HistoryView, ToolbarState};
use std::cell::RefCell;
use std::ops::Range;
use std::io::{BufReader, BufWriter};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WARM_IDLE: Duration = Duration::from_secs(300);
const MAG_SIZE: f32 = 104.0;
const MAG_SOURCE_PX: f32 = 24.0;
const MIN_SELECTION_PX: f64 = 10.0;

#[derive(Clone, Copy)]
struct Drag {
    origin: (f64, f64),
    current: (f64, f64),
}

struct MonitorData {
    frame: MonitorFrame,
    image: Arc<RenderImage>,
}

struct Session {
    id: SessionId,
    mode: Mode,
    monitors: Vec<MonitorData>,
    cursor_monitor: usize,
    drag: Option<Drag>,
    pointer: Option<(f64, f64)>,
    action_sent: bool,
    presented: Vec<bool>,
    ready_sent: bool,
    toolbar: ToolbarState,
}

struct Shared {
    session: RefCell<Option<Session>>,
    views: RefCell<Vec<Entity<MonitorView>>>,
    handles: RefCell<Vec<gpui::WindowHandle<MonitorView>>>,
    #[cfg(target_os = "macos")]
    window_ptrs: RefCell<Vec<usize>>,
    geometry: RefCell<Option<Vec<(i32, i32, u32, u32, f64)>>>,
    writer: Mutex<BufWriter<std::io::Stdout>>,
    last_active_ms: Arc<AtomicU64>,
    last_activity_sent_ms: AtomicU64,
    in_session: Arc<AtomicBool>,
}

impl Shared {
    fn touch(&self) {
        let _ = self.in_session.swap(true, Ordering::SeqCst);
        self.last_active_ms.store(now_ms(), Ordering::SeqCst);
    }

    fn send(&self, msg: &RendererToMain) {
        let mut w = self.writer.lock().unwrap();
        let _ = write_msg(&mut *w, msg);
    }

    fn send_activity(&self, session_id: SessionId) {
        let now = now_ms();
        let last = self.last_activity_sent_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 500 {
            return;
        }
        if self
            .last_activity_sent_ms
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            self.send(&RendererToMain::Activity { session_id });
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct MonitorView {
    index: usize,
    focus_handle: gpui::FocusHandle,
    shared: Rc<Shared>,
}

impl MonitorView {
    fn new(index: usize, shared: Rc<Shared>, cx: &mut Context<Self>) -> Self {
        Self {
            index,
            focus_handle: cx.focus_handle(),
            shared,
        }
    }
}

fn local_to_global(frame: &MonitorFrame, pos: gpui::Point<gpui::Pixels>) -> (f64, f64) {
    let scale = frame.scale.max(0.01);
    (
        frame.x as f64 + pos.x.as_f32() as f64 * scale,
        frame.y as f64 + pos.y.as_f32() as f64 * scale,
    )
}

fn clamp_global(monitors: &[MonitorData], (x, y): (f64, f64)) -> (f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for m in monitors {
        min_x = min_x.min(m.frame.x as f64);
        min_y = min_y.min(m.frame.y as f64);
        max_x = max_x.max(m.frame.x as f64 + m.frame.width as f64);
        max_y = max_y.max(m.frame.y as f64 + m.frame.height as f64);
    }
    if !min_x.is_finite() {
        return (x, y);
    }
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

fn normalized_rect(drag: Drag) -> Rect {
    let x = drag.origin.0.min(drag.current.0);
    let y = drag.origin.1.min(drag.current.1);
    Rect {
        x,
        y,
        width: (drag.current.0 - drag.origin.0).abs(),
        height: (drag.current.1 - drag.origin.1).abs(),
    }
}

fn notify_views(shared: &Rc<Shared>, cx: &mut App) {
    let views = shared.views.borrow().clone();
    for view in views {
        view.update(cx, |_, cx| cx.notify());
    }
}

fn end_session(shared: &Rc<Shared>, cx: &mut App) {
    shared.session.borrow_mut().take();
    // 保温复用：macOS 隐藏窗口而不是销毁，下一次会话直接复用已建好的窗口
    #[cfg(target_os = "macos")]
    {
        // 事件分发期间对当前窗口调 handle.update 会失败，直接通过缓存的 NSWindow 指针 orderOut
        let ptrs = shared.window_ptrs.borrow().clone();
        for ptr in ptrs {
            order_out_raw(ptr);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        // 事件分发期间当前窗口已被 GPUI 借出，立即 handle.update 会失败；
        // 先把句柄摘走，延迟到事件分发结束后销毁重建。
        let handles = std::mem::take(&mut *shared.handles.borrow_mut());
        shared.views.borrow_mut().clear();
        shared.geometry.replace(None);
        cx.spawn(async move |cx| {
            smol::Timer::after(Duration::from_millis(16)).await;
            cx.update(move |cx| {
                for handle in handles {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            });
        })
        .detach();
    }
    let _ = cx;
    shared.in_session.store(false, Ordering::SeqCst);
    shared.last_active_ms.store(now_ms(), Ordering::SeqCst);
}

fn drop_windows(shared: &Rc<Shared>, cx: &mut App) {
    let handles = std::mem::take(&mut *shared.handles.borrow_mut());
    for handle in handles {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    shared.views.borrow_mut().clear();
    #[cfg(target_os = "macos")]
    shared.window_ptrs.borrow_mut().clear();
    shared.geometry.replace(None);
}

fn open_session_state(
    msg_monitors: Vec<MonitorFrame>,
    session_id: SessionId,
    mode: Mode,
    cursor_monitor: usize,
) -> Result<Session, String> {
    let mut monitors = Vec::with_capacity(msg_monitors.len());
    for frame in msg_monitors {
        let expected = (frame.width as usize)
            .checked_mul(frame.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| "帧尺寸溢出".to_string())?;
        if expected != frame.byte_len {
            return Err(format!("帧长度不匹配: {} != {expected}", frame.byte_len));
        }
        let shm = FrameShm::open(&frame.shm_id, frame.byte_len)?;
        let bytes = shm.bytes().to_vec();
        let width = frame.width;
        let height = frame.height;
        let buffer = image::RgbaImage::from_raw(width, height, bytes)
            .ok_or_else(|| "图像缓冲区尺寸不匹配".to_string())?;
        let image = Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
            image::Frame::new(buffer),
        ])));
        monitors.push(MonitorData { frame, image });
    }
    if monitors.is_empty() {
        return Err("没有可绘制的显示器".to_string());
    }
    let cursor_monitor = cursor_monitor.min(monitors.len() - 1);
    let presented = vec![false; monitors.len()];
    Ok(Session {
        id: session_id,
        mode,
        monitors,
        cursor_monitor,
        drag: None,
        pointer: None,
        action_sent: false,
        presented,
        ready_sent: false,
        toolbar: ToolbarState::new(mode == Mode::Toolbar),
    })
}

fn pick_display_id(cx: &App, m: &MonitorFrame) -> Option<gpui::DisplayId> {
    let target_w = m.width as f32 / m.scale.max(0.01) as f32;
    let target_h = m.height as f32 / m.scale.max(0.01) as f32;
    let displays = cx.displays();
    let matched: Vec<_> = displays
        .iter()
        .filter(|d| {
            let s = d.bounds().size;
            (s.width.as_f32() - target_w).abs() <= 2.5
                && (s.height.as_f32() - target_h).abs() <= 2.5
        })
        .collect();
    matched
        .get(m.index % matched.len().max(1))
        .copied()
        .or_else(|| displays.get(m.index))
        .or_else(|| displays.first())
        .map(|d| d.id())
}

fn window_options(cx: &App, m: &MonitorFrame, cursor_monitor: usize) -> WindowOptions {
    let scale = m.scale.max(0.01) as f32;
    let logical_w = m.width as f32 / scale;
    let logical_h = m.height as f32 / scale;
    // macOS 的 GPUI 窗口坐标相对目标屏；Windows/Linux 使用全局逻辑坐标落位
    #[cfg(target_os = "macos")]
    let origin = point(px(0.), px(0.));
    #[cfg(not(target_os = "macos"))]
    let origin = point(px(m.x as f32 / scale), px(m.y as f32 / scale));
    let is_cursor = m.index == cursor_monitor;
    #[cfg(target_os = "linux")]
    let kind = if std::env::var_os("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
        WindowKind::LayerShell(LayerShellOptions {
            namespace: "moment-overlay".into(),
            layer: Layer::Overlay,
            anchor: Anchor::all(),
            exclusive_zone: None,
            exclusive_edge: None,
            margin: None,
            keyboard_interactivity: if is_cursor {
                KeyboardInteractivity::Exclusive
            } else {
                KeyboardInteractivity::None
            },
        })
    } else {
        WindowKind::PopUp
    };
    #[cfg(target_os = "windows")]
    let kind = WindowKind::PopUp;
    #[cfg(target_os = "macos")]
    let kind = WindowKind::Normal;

    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin,
            size: size(px(logical_w), px(logical_h)),
        })),
        display_id: pick_display_id(cx, m),
        titlebar: None,
        window_decorations: None,
        // macOS 先隐藏建窗，所有屏建好后再统一显示；其他平台直接显示并由 GPUI 按显示器落位
        focus: is_cursor,
        show: !cfg!(target_os = "macos"),
        kind,
        is_movable: false,
        app_owns_titlebar_drag: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: gpui::WindowBackgroundAppearance::Opaque,
        app_id: None,
        window_min_size: None,
        tabbing_identifier: None,
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
fn configure_macos_overlay(window: &mut Window) {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    use raw_window_handle::RawWindowHandle;

    let handle = raw_window_handle::HasWindowHandle::window_handle(window);
    let Ok(handle) = handle else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    let ns_view = appkit.ns_view.as_ptr() as *mut AnyObject;
    // SAFETY: ns_view 是 GPUI 创建并保持存活的 NSView，这里只查询其所属 NSWindow 并设置窗口属性
    unsafe {
        let ns_window: *mut AnyObject = msg_send![ns_view, window];
        if ns_window.is_null() {
            return;
        }
        // Borderless + level 25（盖住菜单栏） + 全 Space 可见，与旧 WebView 覆盖层一致
        let _: () = msg_send![ns_window, setStyleMask: 0usize];
        let _: () = msg_send![ns_window, setLevel: 25i64];
        let _: () = msg_send![ns_window, setCollectionBehavior: (1usize | (1usize << 8))];
        let _: () = msg_send![ns_window, setHidesOnDeactivate: Bool::NO];
        let _: () = msg_send![ns_window, setOpaque: Bool::YES];
        let _: () = msg_send![ns_window, setHasShadow: Bool::NO];
        let _: () = msg_send![ns_window, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        let _: Bool = msg_send![ns_window, makeFirstResponder: ns_view];
    }
}

#[cfg(not(target_os = "macos"))]
fn configure_macos_overlay(_window: &mut Window) {}

fn geometry_of(monitors: &[MonitorFrame]) -> Vec<(i32, i32, u32, u32, f64)> {
    monitors
        .iter()
        .map(|m| (m.x, m.y, m.width, m.height, m.scale))
        .collect()
}

#[cfg(target_os = "macos")]
fn macos_window_ptr(window: &Window) -> Option<*mut objc2::runtime::AnyObject> {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    use raw_window_handle::RawWindowHandle;
    let handle = raw_window_handle::HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    let ns_view = appkit.ns_view.as_ptr() as *mut AnyObject;
    // SAFETY: ns_view 由 GPUI 窗口持有，window 存活期间有效
    unsafe {
        let ns_window: *mut AnyObject = msg_send![ns_view, window];
        if ns_window.is_null() {
            let _ = Bool::NO;
            None
        } else {
            Some(ns_window)
        }
    }
}

#[cfg(target_os = "macos")]
fn show_overlay_window(window: &mut Window, cursor: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let Some(ns_window) = macos_window_ptr(window) else {
        return;
    };
    // SAFETY: ns_window 为当前窗口的 NSWindow
    unsafe {
        if cursor {
            let _: () =
                msg_send![ns_window, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        } else {
            let _: () = msg_send![ns_window, orderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
}

#[cfg(target_os = "macos")]
fn record_macos_ptr(shared: &Rc<Shared>, index: usize, window: &Window) {
    let Some(ptr) = macos_window_ptr(window) else {
        return;
    };
    let mut ptrs = shared.window_ptrs.borrow_mut();
    if ptrs.len() <= index {
        ptrs.resize(index + 1, 0);
    }
    ptrs[index] = ptr as usize;
}

#[cfg(target_os = "macos")]
fn order_out_raw(ptr: usize) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    if ptr == 0 {
        return;
    }
    let ns_window = ptr as *mut AnyObject;
    // SAFETY: 指针由存活窗口的 NSView.window 获取，仅在窗口销毁/重建时清空列表
    unsafe {
        let _: () = msg_send![ns_window, orderOut: std::ptr::null_mut::<AnyObject>()];
    }
}

#[cfg(not(target_os = "macos"))]
fn show_overlay_window(_window: &mut Window, _cursor: bool) {}

fn monitor_frames(session: &Session) -> Vec<MonitorFrame> {
    session.monitors.iter().map(|m| m.frame.clone()).collect()
}

fn tiles_for(session: &Session) -> Vec<SourceTile> {
    if let Some(h) = &session.toolbar.history {
        if let Some(monitor) = session.monitors.get(h.monitor) {
            let f = &monitor.frame;
            return vec![SourceTile {
                rect: (f.x as f64, f.y as f64, f.width as f64, f.height as f64),
                px_width: h.width,
                px_height: h.height,
                pixels: annotate::TilePixels::Cpu(h.pixels.clone()),
            }];
        }
    }
    session
        .monitors
        .iter()
        .map(|m| SourceTile {
            rect: (
                m.frame.x as f64,
                m.frame.y as f64,
                m.frame.width as f64,
                m.frame.height as f64,
            ),
            px_width: m.frame.width,
            px_height: m.frame.height,
            pixels: annotate::TilePixels::Gpu(m.image.clone()),
        })
        .collect()
}

fn toolbar_bounds(session: &Session) -> (f64, f64, f64, f64) {
    if let Some(h) = &session.toolbar.history {
        if let Some(m) = session.monitors.get(h.monitor) {
            return (
                m.frame.x as f64,
                m.frame.y as f64,
                (m.frame.x + m.frame.width as i32) as f64,
                (m.frame.y + m.frame.height as i32) as f64,
            );
        }
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for m in &session.monitors {
        min_x = min_x.min(m.frame.x as f64);
        min_y = min_y.min(m.frame.y as f64);
        max_x = max_x.max((m.frame.x + m.frame.width as i32) as f64);
        max_y = max_y.max((m.frame.y + m.frame.height as i32) as f64);
    }
    (min_x, min_y, max_x, max_y)
}

fn clamp_toolbar_point(session: &Session, g: (f64, f64)) -> (f64, f64) {
    let (min_x, min_y, max_x, max_y) = toolbar_bounds(session);
    if !min_x.is_finite() {
        return g;
    }
    (g.0.clamp(min_x, max_x), g.1.clamp(min_y, max_y))
}

fn normalize_sel(a: (f64, f64), b: (f64, f64)) -> Rect {
    Rect {
        x: a.0.min(b.0),
        y: a.1.min(b.1),
        width: (b.0 - a.0).abs(),
        height: (b.1 - a.1).abs(),
    }
}

fn clamp_rect(rect: Rect, bounds: (f64, f64, f64, f64)) -> Rect {
    let (min_x, min_y, max_x, max_y) = bounds;
    let w = rect.width.min((max_x - min_x).max(1.0));
    let h = rect.height.min((max_y - min_y).max(1.0));
    let x = rect.x.clamp(min_x, (max_x - w).max(min_x));
    let y = rect.y.clamp(min_y, (max_y - h).max(min_y));
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

fn point_in_rect(p: (f64, f64), r: &Rect) -> bool {
    p.0 >= r.x && p.1 >= r.y && p.0 <= r.x + r.width && p.1 <= r.y + r.height
}

fn selection_corner_hit(sel: &Rect, frame: &MonitorFrame, pos: (f32, f32)) -> Option<(f64, f64)> {
    let scale = frame.scale.max(0.01) as f32;
    let to_local = |gx: f64, gy: f64| -> (f32, f32) {
        (
            (gx - frame.x as f64) as f32 / scale,
            (gy - frame.y as f64) as f32 / scale,
        )
    };
    let corners = [
        (sel.x, sel.y, sel.x + sel.width, sel.y + sel.height),
        (sel.x + sel.width, sel.y, sel.x, sel.y + sel.height),
        (sel.x, sel.y + sel.height, sel.x + sel.width, sel.y),
        (sel.x + sel.width, sel.y + sel.height, sel.x, sel.y),
    ];
    for (cx, cy, ax, ay) in corners {
        let (lx, ly) = to_local(cx, cy);
        if (pos.0 - lx).abs() <= 8.0 && (pos.1 - ly).abs() <= 8.0 {
            return Some((ax, ay));
        }
    }
    None
}

/// 工具栏按钮对应的动作执行（在锁外调用）
fn execute_btn(shared: &Rc<Shared>, btn: Btn) {
    let mut outbound: Option<RendererToMain> = None;
    let mut history_req: Option<(SessionId, u64, i32)> = None;
    let changed = {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        let tiles = tiles_for(session);
        let t = &mut session.toolbar;
        match btn {
            Btn::Tool(tool) => {
                t.finish_text_edit(&tiles);
                t.active_tool = if t.active_tool == Some(tool) { None } else { Some(tool) };
                t.picking = false;
                t.selected = None;
                t.show_color_picker = false;
                t.show_style_panel = false;
            }
            Btn::Swatch => {
                t.show_color_picker = !t.show_color_picker;
                t.show_style_panel = false;
            }
            Btn::StyleBtn => {
                t.show_style_panel = !t.show_style_panel;
                t.show_color_picker = false;
            }
            Btn::Family(i) => {
                t.style.font_family = match i {
                    0 => annotate::FontFamily::Sans,
                    1 => annotate::FontFamily::Serif,
                    _ => annotate::FontFamily::Mono,
                };
            }
            Btn::Undo => {
                if let Some(edit) = t.text_edit.as_mut() {
                    edit.undo();
                } else {
                    t.undo(&tiles);
                }
            }
            Btn::Redo => {
                if let Some(edit) = t.text_edit.as_mut() {
                    edit.redo();
                } else {
                    t.redo(&tiles);
                }
            }
            Btn::Cancel => {
                t.show_color_picker = false;
                t.show_style_panel = false;
                if !t.action_pending {
                    t.action_pending = true;
                    outbound = Some(RendererToMain::Action {
                        session_id: session.id,
                        action: Action::Cancel,
                    });
                }
            }
            Btn::Color(i) => {
                t.style.color = annotate::PALETTE[i];
                t.show_color_picker = false;
            }
            Btn::Width(i) => t.style.stroke_width = annotate::STROKE_WIDTHS[i],
            Btn::FontSize(i) => t.style.font_size = annotate::FONT_SIZES[i],
            Btn::Bold => t.style.bold = !t.style.bold,
            Btn::Italic => t.style.italic = !t.style.italic,
            Btn::ConfirmHistory(confirmed) => {
                if confirmed {
                    let delta = t.confirm_history.take().unwrap_or(0);
                    t.history_request_id += 1;
                    history_req = Some((session.id, t.history_request_id, delta));
                    t.history_pending = true;
                    t.reset_frame_state();
                } else {
                    t.confirm_history = None;
                }
            }
            Btn::Copy | Btn::Save | Btn::Pin | Btn::Ocr | Btn::LongScreenshot => {
                t.show_color_picker = false;
                t.show_style_panel = false;
                if t.action_pending {
                    t.set_toast("正在处理中…", now_ms());
                } else {
                    t.finish_text_edit(&tiles);
                    match t.selection {
                        None => t.set_toast("请先框选区域", now_ms()),
                        Some(rect) => {
                            let action = match btn {
                                Btn::Ocr => {
                                    if t.is_history() {
                                        match t.compose(&tiles, rect, false) {
                                            Ok(px) => {
                                                let w = rect.width.round() as u32;
                                                let h = rect.height.round() as u32;
                                                t.clear_pending_shms();
                                                match t.shared_image(px, w, h) {
                                                    Ok(img) => Some(Action::Ocr {
                                                        rect,
                                                        composite: Some(img),
                                                    }),
                                                    Err(e) => {
                                                        t.set_toast(format!("合图失败: {e}"), now_ms());
                                                        None
                                                    }
                                                }
                                            }
                                            Err(e) => {
                                                t.set_toast(format!("合图失败: {e}"), now_ms());
                                                None
                                            }
                                        }
                                    } else {
                                        Some(Action::Ocr { rect, composite: None })
                                    }
                                }
                                Btn::LongScreenshot => {
                                    let w = rect.width.round();
                                    let h = rect.height.round();
                                    if t.is_history() {
                                        t.set_toast("长截图仅支持本轮实时选区，请重新截图", now_ms());
                                        None
                                    } else if w < 40.0 || h < 40.0 {
                                        t.set_toast("选区太小，无法开始长截图", now_ms());
                                        None
                                    } else if !selection_single_monitor(&rect, &session.monitors) {
                                        t.set_toast("长截图仅支持单显示器内的选区，请重新框选", now_ms());
                                        None
                                    } else {
                                        Some(Action::LongScreenshot { rect })
                                    }
                                }
                                kind => match t.compose(&tiles, rect, true) {
                                    Ok(px) => {
                                        let w = rect.width.round() as u32;
                                        let h = rect.height.round() as u32;
                                        t.clear_pending_shms();
                                        match t.shared_image(px, w, h) {
                                            Ok(img) => Some(match kind {
                                                Btn::Copy => Action::Copy { rect, composite: img },
                                                Btn::Save => Action::Save { rect, composite: img },
                                                Btn::Pin => Action::Pin { rect, composite: img },
                                                _ => unreachable!(),
                                            }),
                                            Err(e) => {
                                                t.set_toast(format!("合图失败: {e}"), now_ms());
                                                None
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        t.set_toast(format!("合图失败: {e}"), now_ms());
                                        None
                                    }
                                },
                            };
                            if let Some(action) = action {
                                t.action_pending = true;
                                outbound = Some(RendererToMain::Action {
                                    session_id: session.id,
                                    action,
                                });
                            }
                        }
                    }
                }
            }
        }
        true
    };
    if changed {
        if let Some(msg) = outbound {
            shared.send(&msg);
        }
        if let Some((session_id, request_id, delta)) = history_req {
            shared.send(&RendererToMain::History {
                session_id,
                request_id,
                delta,
            });
        }
    }
}

fn selection_single_monitor(rect: &Rect, monitors: &[MonitorData]) -> bool {
    let x = rect.x.round() as i32;
    let y = rect.y.round() as i32;
    let w = rect.width.round() as i32;
    let h = rect.height.round() as i32;
    monitors.iter().any(|m| {
        x >= m.frame.x
            && y >= m.frame.y
            && x + w <= m.frame.x + m.frame.width as i32
            && y + h <= m.frame.y + m.frame.height as i32
    })
}

fn handle_prepare(
    shared: &Rc<Shared>,
    session_id: SessionId,
    mode: Mode,
    cursor_monitor: usize,
    monitors: Vec<MonitorFrame>,
    cx: &mut App,
) {
    end_session(shared, cx);
    let geometry = geometry_of(&monitors);
    let session = match open_session_state(monitors, session_id, mode, cursor_monitor) {
        Ok(s) => s,
        Err(message) => {
            shared.send(&RendererToMain::Error {
                session_id: Some(session_id),
                message,
            });
            return;
        }
    };
    shared.touch();
    shared.session.replace(Some(session));

    #[cfg(target_os = "macos")]
    let can_reuse = {
        let handles = shared.handles.borrow();
        let cached = shared.geometry.borrow();
        handles.len() > 0
            && handles.len() == geometry.len()
            && cached.as_ref().map(|g| *g == geometry).unwrap_or(false)
    };
    #[cfg(not(target_os = "macos"))]
    let can_reuse = false;

    if can_reuse {
        let handles = shared.handles.borrow().clone();
        for (i, handle) in handles.into_iter().enumerate() {
            let is_cursor = i == cursor_monitor;
            let shared_frame = shared.clone();
            #[cfg(target_os = "macos")]
            let shared_ptr = shared.clone();
            let _ = handle.update(cx, |_, window, cx| {
                #[cfg(target_os = "macos")]
                record_macos_ptr(&shared_ptr, i, window);
                show_overlay_window(window, is_cursor);
                if is_cursor {
                    window.activate_window();
                    cx.activate(true);
                }
                window.on_next_frame(move |_window, cx| {
                    mark_presented(&shared_frame, session_id, i, cx);
                });
            });
        }
        notify_views(shared, cx);
        return;
    }

    drop_windows(shared, cx);
    shared.geometry.replace(Some(geometry));
    let shared = shared.clone();
    cx.spawn(async move |cx| {
        let (session_id, frames) = {
            let guard = shared.session.borrow();
            let Some(session) = guard.as_ref() else {
                return Ok::<(), anyhow::Error>(());
            };
            (
                session.id,
                session
                    .monitors
                    .iter()
                    .map(|m| m.frame.clone())
                    .collect::<Vec<_>>(),
            )
        };

        for frame in frames {
            if shared.session.borrow().as_ref().map(|s| s.id) != Some(session_id) {
                return Ok(());
            }
            let options = cx.update(|cx| window_options(cx, &frame, cursor_monitor));
            let shared_w = shared.clone();
            let index = frame.index;
            let monitor_rect = (frame.x, frame.y, frame.width, frame.height);
            let opened = cx
                .open_window(options, move |window, cx| {
                    configure_macos_overlay(window);
                    #[cfg(target_os = "windows")]
                    if let Some(ptr) = native_window::from_window(window) {
                        native_window::exclude_from_capture(ptr);
                        // GPUI 在混合 DPI 多屏上按主屏缩放换算副屏窗口尺寸会偏小（如 1.25/1.5），
                        // 这里直接按显示器物理矩形重设客户区，保证任意 DPI 组合都铺满目标屏
                        native_window::set_client_frame(
                            ptr,
                            monitor_rect.0,
                            monitor_rect.1,
                            monitor_rect.2,
                            monitor_rect.3,
                        );
                    }
                    let view = cx.new(|cx| MonitorView::new(index, shared_w.clone(), cx));
                    let fh = view.read(cx).focus_handle.clone();
                    window.focus(&fh, cx);
                    shared_w.views.borrow_mut().push(view.clone());
                    view
                })
                .await;
            let handle = match opened {
                Ok(handle) => handle,
                Err(err) => {
                    let message = if err.to_string().contains("layer_shell") {
                        "当前 Wayland 合成器不支持 layer-shell 覆盖层，请切换到 X11 会话或设置 MOMENTOCR_OVERLAY=webview".to_string()
                    } else {
                        format!("创建覆盖层窗口失败: {err}")
                    };
                    let shared_err = shared.clone();
                    let _ = cx.update(move |cx| {
                        shared_err.send(&RendererToMain::Error {
                            session_id: Some(session_id),
                            message,
                        });
                        end_session(&shared_err, cx);
                    });
                    return Ok(());
                }
            };
            {
                let mut handles = shared.handles.borrow_mut();
                if shared.session.borrow().as_ref().map(|s| s.id) == Some(session_id) {
                    handles.push(handle.clone());
                } else {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                    return Ok(());
                }
            }
        }
        // 所有屏窗口都建好后再一起显示，避免逐屏闪烁
        let handles = shared.handles.borrow().clone();
        for (index, handle) in handles.into_iter().enumerate() {
            let is_cursor = index == cursor_monitor_of(&shared, session_id);
            let shared_frame = shared.clone();
            #[cfg(target_os = "macos")]
            let shared_ptr = shared.clone();
            let _ = handle.update(cx, |_, window, cx| {
                #[cfg(target_os = "macos")]
                record_macos_ptr(&shared_ptr, index, window);
                show_overlay_window(window, is_cursor);
                if is_cursor {
                    window.activate_window();
                    cx.activate(true);
                }
                window.on_next_frame(move |_window, cx| {
                    mark_presented(&shared_frame, session_id, index, cx);
                });
            });
        }
        let shared_notify = shared.clone();
        cx.update(move |cx| notify_views(&shared_notify, cx));
        Ok(())
    })
    .detach_and_log_err(cx);
}

fn cursor_monitor_of(shared: &Rc<Shared>, session_id: SessionId) -> usize {
    shared
        .session
        .borrow()
        .as_ref()
        .filter(|s| s.id == session_id)
        .map(|s| s.cursor_monitor)
        .unwrap_or(0)
}

fn mark_presented(shared: &Rc<Shared>, session_id: SessionId, index: usize, cx: &mut App) {
    let ready = {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.id != session_id || session.ready_sent {
            return;
        }
        if let Some(slot) = session.presented.get_mut(index) {
            *slot = true;
        }
        if session.presented.iter().all(|p| *p) {
            session.ready_sent = true;
            true
        } else {
            false
        }
    };
    if ready {
        shared.send(&RendererToMain::Ready { session_id });
        // smoke: 自动化冒烟钩子，仅在环境变量设置时模拟框选/取消，正常使用不生效
        if let Ok(action) = std::env::var("MOMENTOCR_SMOKE_INSTANT") {
            let shared_smoke = shared.clone();
            cx.spawn(async move |cx| {
                smol::Timer::after(Duration::from_millis(350)).await;
                cx.update(move |cx| {
                    if action == "cancel" {
                        handle_escape(&shared_smoke, cx);
                    } else {
                        handle_mouse_down(&shared_smoke, 0, point(px(60.0), px(60.0)), false, cx);
                        handle_mouse_move(&shared_smoke, 0, point(px(260.0), px(180.0)), cx);
                        handle_mouse_up(&shared_smoke, 0, point(px(260.0), px(180.0)), cx);
                    }
                });
            })
            .detach();
        }
    }
}

fn handle_dismiss(shared: &Rc<Shared>, cx: &mut App) {
    end_session(shared, cx);
}

struct ActiveTextBox {
    idx: Option<usize>,
    frame: text_edit::TextBoxFrame,
    anchor_phys: (f64, f64),
    size_phys: (f64, f64),
    rotation: f64,
}

fn active_text_box(session: &mut Session, frame: &MonitorFrame) -> Option<ActiveTextBox> {
    let scale = frame.scale.max(0.01) as f64;
    let mut eng = annotate::TextEngine::new();
    if let Some(edit) = session.toolbar.text_edit.as_ref() {
        let anchor = edit.anchor;
        let (w, h) = edit.text_size(&mut eng);
        let lx = (anchor.0 - frame.x as f64) / scale;
        let ly = (anchor.1 - frame.y as f64) / scale;
        let tf = text_edit::TextBoxFrame::new((lx, ly), (w as f64, h as f64), edit.rotation);
        return Some(ActiveTextBox {
            idx: None,
            frame: tf,
            anchor_phys: anchor,
            size_phys: (w as f64 * scale, h as f64 * scale),
            rotation: edit.rotation,
        });
    }
    if session.toolbar.active_tool.is_none() {
        if let Some(idx) = session.toolbar.selected {
            if let Some(item) = session.toolbar.annotations.get(idx) {
                let a = &item.annotation;
                if a.tool == annotate::Tool::Text {
                    let (wp, hp) = eng.measure(
                        &a.text,
                        a.font_size,
                        a.font_family,
                        a.bold,
                        a.italic,
                    );
                    let wp = wp.max(1.0);
                    let hp = hp.max(1.0);
                    let lx = (a.start.0 - frame.x as f64) / scale;
                    let ly = (a.start.1 - frame.y as f64) / scale;
                    let tf = text_edit::TextBoxFrame::new(
                        (lx, ly),
                        (wp / scale, hp / scale),
                        a.rotation,
                    );
                    return Some(ActiveTextBox {
                        idx: Some(idx),
                        frame: tf,
                        anchor_phys: a.start,
                        size_phys: (wp, hp),
                        rotation: a.rotation,
                    });
                }
            }
        }
    }
    None
}

fn active_text_frame_immutable(
    session: &Session,
    frame: &MonitorFrame,
) -> Option<text_edit::TextBoxFrame> {
    let scale = frame.scale.max(0.01) as f64;
    let mut eng = annotate::TextEngine::new();
    if let Some(edit) = session.toolbar.text_edit.as_ref() {
        let lx = (edit.anchor.0 - frame.x as f64) / scale;
        let ly = (edit.anchor.1 - frame.y as f64) / scale;
        let (w, h) = edit.text_size(&mut eng);
        return Some(text_edit::TextBoxFrame::new(
            (lx, ly),
            (w as f64, h as f64),
            edit.rotation,
        ));
    }
    if session.toolbar.active_tool.is_none() {
        if let Some(idx) = session.toolbar.selected {
            if let Some(item) = session.toolbar.annotations.get(idx) {
                let a = &item.annotation;
                if a.tool == annotate::Tool::Text {
                    let (wp, hp) = eng.measure(
                        &a.text,
                        a.font_size,
                        a.font_family,
                        a.bold,
                        a.italic,
                    );
                    let lx = (a.start.0 - frame.x as f64) / scale;
                    let ly = (a.start.1 - frame.y as f64) / scale;
                    return Some(text_edit::TextBoxFrame::new(
                        (lx, ly),
                        (wp.max(1.0) / scale, hp.max(1.0) / scale),
                        a.rotation,
                    ));
                }
            }
        }
    }
    None
}

fn try_text_box_mouse_down(
    session: &mut Session,
    frame: &MonitorFrame,
    pos_f: (f32, f32),
    g: (f64, f64),
    extend_selection: bool,
) -> bool {
    let Some(active) = active_text_box(session, frame) else {
        return false;
    };
    let scale = frame.scale.max(0.01) as f64;
    if let Some(hit) = active.frame.hit(pos_f) {
        match hit {
            text_edit::TextBoxHit::Rotate => {
                let center_phys = (
                    frame.x as f64 + active.frame.center.0 * scale,
                    frame.y as f64 + active.frame.center.1 * scale,
                );
                let start_angle = (g.1 - center_phys.1).atan2(g.0 - center_phys.0);
                let before = active
                    .idx
                    .and_then(|i| session.toolbar.annotations.get(i).map(|it| it.annotation.clone()));
                session.toolbar.text_rotate_drag = Some(toolbar::TextRotateDrag {
                    idx: active.idx,
                    center: center_phys,
                    start_angle,
                    start_rotation: active.rotation,
                    start_pointer: g,
                    moved: false,
                    before,
                });
                return true;
            }
            text_edit::TextBoxHit::FlipH => {
                let horizontal = true;
                if let Some(idx) = active.idx {
                    let tiles = tiles_for(session);
                    session.toolbar.toggle_text_flip(idx, horizontal, &tiles);
                } else {
                    session.toolbar.toggle_text_edit_flip(horizontal);
                }
                return true;
            }
            text_edit::TextBoxHit::Corner(corner) => {
                let fixed = text_edit::text_box_corner_world(
                    active.anchor_phys,
                    active.size_phys,
                    corner,
                    active.rotation,
                );
                let diag = active.size_phys.0.hypot(active.size_phys.1).max(1.0);
                let (start_font, min_font, max_font, before) = match active.idx {
                    Some(idx) => {
                        let a = session.toolbar.annotations[idx].annotation.clone();
                        let f = a.font_size;
                        (f, 6.0 * scale as f32, 400.0 * scale as f32, Some(a))
                    }
                    None => {
                        let f = session
                            .toolbar
                            .text_edit
                            .as_ref()
                            .map(|e| e.style.font_size)
                            .unwrap_or(16.0);
                        (f, 6.0, 400.0, None)
                    }
                };
                session.toolbar.text_box_drag = Some(toolbar::TextBoxDrag {
                    idx: active.idx,
                    corner,
                    fixed,
                    start_diag: diag,
                    start_font,
                    min_font,
                    max_font,
                    edit_scale: scale as f32,
                    before,
                });
                return true;
            }
        }
    }
    if active.idx.is_none() && active.frame.contains(pos_f) {
        let lx = active.frame.center.0 - active.frame.width / 2.0;
        let ly = active.frame.center.1 - active.frame.height / 2.0;
        let anchor = session
            .toolbar
            .text_edit
            .as_ref()
            .map(|e| e.anchor)
            .unwrap_or(active.anchor_phys);
        session.toolbar.edit_drag = Some(toolbar::TextEditDrag {
            start_pointer: g,
            start_anchor: anchor,
            local: (pos_f.0 - lx as f32, pos_f.1 - ly as f32),
            extend: extend_selection,
            moved: false,
        });
        return true;
    }
    false
}

fn apply_text_box_drag(t: &mut ToolbarState, tiles: &[annotate::SourceTile], pointer: (f64, f64)) {
    let Some(drag) = t.text_box_drag.clone() else {
        return;
    };
    if let Some(idx) = drag.idx {
        let ratio = text_edit::text_box_scale(drag.fixed, pointer, drag.start_diag) as f32;
        let font = (drag.start_font * ratio).clamp(drag.min_font, drag.max_font);
        t.resize_text_annotation(idx, drag.corner, drag.fixed, font, tiles);
    } else {
        t.drag_text_edit_box(
            drag.corner,
            drag.fixed,
            drag.start_diag,
            drag.start_font,
            drag.min_font,
            drag.max_font,
            drag.edit_scale,
            pointer,
        );
    }
}

fn handle_mouse_down(
    shared: &Rc<Shared>,
    idx: usize,
    pos: gpui::Point<gpui::Pixels>,
    extend_selection: bool,
    cx: &mut App,
) {
    let pos_f = (pos.x.as_f32(), pos.y.as_f32());
    let mut changed = false;
    let mut execute: Option<Btn> = None;
    let mut pick_hex: Option<String> = None;
    {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.action_sent || !session.ready_sent {
            return;
        }
        let Some(monitor) = session.monitors.get(idx) else {
            return;
        };
        let frame = monitor.frame.clone();
        let g = clamp_global(&session.monitors, local_to_global(&frame, pos));
        if session.mode == Mode::Instant {
            if session.drag.is_some() {
                return;
            }
            session.drag = Some(Drag {
                origin: g,
                current: g,
            });
            session.pointer = Some(g);
            shared.send_activity(session.id);
            changed = true;
        } else if session.toolbar.enabled {
            if let Some(hm) = session.toolbar.history.as_ref().map(|h| h.monitor) {
                if hm != idx {
                    return;
                }
            }
            session.pointer = Some(g);
            shared.send_activity(session.id);
            changed = true;
            let frames = monitor_frames(session);
            let owner =
                toolbar::owner_monitor(session.toolbar.selection, &frames, session.cursor_monitor);
            let mut clicked = None;
            let mut on_panel = false;
            if owner == idx {
                if let Some(layout) = toolbar::layout(&session.toolbar, &frames, owner) {
                    clicked = layout.hit(pos_f.0, pos_f.1);
                    on_panel = layout.panel_contains(pos_f.0, pos_f.1);
                }
            }
            if let Some(btn) = clicked {
                if matches!(btn, Btn::ConfirmHistory(false)) {
                    session.toolbar.confirm_history = None;
                } else {
                    execute = Some(btn);
                }
            } else if on_panel {
                // 点击工具栏空白处：不穿透到画布
            } else if session.toolbar.confirm_history.is_some() {
                session.toolbar.confirm_history = None;
            } else if session.toolbar.show_color_picker || session.toolbar.show_style_panel {
                session.toolbar.show_color_picker = false;
                session.toolbar.show_style_panel = false;
            } else if session.toolbar.action_pending {
                // 动作提交中：等待宿主回复，不接受新操作
            } else if try_text_box_mouse_down(session, &frame, pos_f, g, extend_selection) {
                // 已开始文字控制框操作（旋转/翻转/缩放/编辑中拖动或待定光标）
            } else if session.toolbar.text_edit.is_some() {
                let tiles = tiles_for(session);
                session.toolbar.finish_text_edit(&tiles);
            } else if session.toolbar.picking {
                let tiles = tiles_for(session);
                let rgb = annotate::sample_source(&tiles, g.0, g.1);
                let hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                pick_hex = Some(hex.clone());
                session.toolbar.set_toast(format!("已复制 {hex}"), now_ms());
            } else if let Some(tool) = session.toolbar.active_tool {
                let start = clamp_toolbar_point(session, g);
                if tool == annotate::Tool::Text {
                    let scale = frame.scale.max(0.01) as f32;
                    let double = session.toolbar.is_double_click(g, now_ms());
                    let reedited = double
                        && session
                            .toolbar
                            .hit_annotation(g)
                            .map(|hit| session.toolbar.begin_text_reedit(hit, scale))
                            .unwrap_or(false);
                    if !reedited {
                        session.toolbar.begin_text_edit(start, scale);
                    }
                } else {
                    let scale = frame.scale.max(0.01) as f32;
                    let mut st = session.toolbar.style;
                    st.stroke_width *= scale;
                    st.font_size *= scale;
                    let mut a = annotate::Annotation::new(tool, start, &st);
                    a.end = start;
                    session.toolbar.draft = Some(a);
                }
            } else if let Some(sel) = session.toolbar.selection {
                if let Some(anchor) = selection_corner_hit(&sel, &frame, pos_f) {
                    session.toolbar.sel_drag = Some(toolbar::SelDrag::Resize { anchor });
                    session.toolbar.selected = None;
                } else if point_in_rect(g, &sel) {
                    let scale = frame.scale.max(0.01) as f32;
                    let double = session.toolbar.is_double_click(g, now_ms());
                    let mut reedited = false;
                    if double {
                        if let Some(hit) = session.toolbar.hit_annotation(g) {
                            reedited = session.toolbar.begin_text_reedit(hit, scale);
                        }
                    }
                    if reedited {
                        // 已进入文字重编辑
                    } else if let Some(hit) = session.toolbar.hit_annotation(g) {
                        session.toolbar.selected = Some(hit);
                        session.toolbar.annot_drag = Some((hit, g));
                    } else {
                        session.toolbar.sel_drag = Some(toolbar::SelDrag::Move { last: g });
                    }
                } else {
                    session.drag = Some(Drag {
                        origin: g,
                        current: g,
                    });
                    session.toolbar.selection = None;
                    session.toolbar.annotations.clear();
                    session.toolbar.reset_history();
                    session.toolbar.selected = None;
                    session.toolbar.draft = None;
                }
            } else {
                session.drag = Some(Drag {
                    origin: g,
                    current: g,
                });
            }
        }
    }
    if let Some(hex) = pick_hex {
        cx.write_to_clipboard(ClipboardItem::new_string(hex));
    }
    if let Some(btn) = execute {
        execute_btn(shared, btn);
    }
    if changed {
        notify_views(shared, cx);
    }
}

fn handle_mouse_move(
    shared: &Rc<Shared>,
    idx: usize,
    pos: gpui::Point<gpui::Pixels>,
    cx: &mut App,
) {
    let mut changed = false;
    {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.action_sent || !session.ready_sent {
            return;
        }
        let Some(monitor) = session.monitors.get(idx) else {
            return;
        };
        let frame = monitor.frame.clone();
        let g = clamp_global(&session.monitors, local_to_global(&frame, pos));
        if session.mode == Mode::Instant {
            session.pointer = Some(g);
            let mut ch = false;
            if let Some(drag) = session.drag.as_mut() {
                if drag.current != g {
                    drag.current = g;
                    ch = true;
                }
            } else {
                ch = true;
            }
            if ch {
                shared.send_activity(session.id);
            }
            changed = ch;
        } else if session.toolbar.enabled {
            if let Some(hm) = session.toolbar.history.as_ref().map(|h| h.monitor) {
                if hm != idx {
                    return;
                }
            }
            session.pointer = Some(g);
            let gg = clamp_toolbar_point(session, g);
            let bounds = toolbar_bounds(session);
            let tiles = tiles_for(session);
            let t = &mut session.toolbar;
            if let Some(drag) = t.text_rotate_drag.clone() {
                let scale = frame.scale.max(0.01) as f64;
                let moved = drag.moved
                    || (gg.0 - drag.start_pointer.0).hypot(gg.1 - drag.start_pointer.1) > 3.0 * scale;
                if moved {
                    let angle = (gg.1 - drag.center.1).atan2(gg.0 - drag.center.0);
                    let rotation = drag.start_rotation + (angle - drag.start_angle).to_degrees();
                    if let Some(idx) = drag.idx {
                        t.rotate_text_annotation(idx, rotation, &tiles);
                    } else {
                        t.rotate_text_edit(rotation);
                    }
                    if let Some(d) = t.text_rotate_drag.as_mut() {
                        d.moved = true;
                    }
                }
            } else if let Some(drag) = t.edit_drag.clone() {
                let scale = frame.scale.max(0.01) as f64;
                let dist = (gg.0 - drag.start_pointer.0).hypot(gg.1 - drag.start_pointer.1);
                if drag.moved || dist > 3.0 * scale {
                    let d = (gg.0 - drag.start_pointer.0, gg.1 - drag.start_pointer.1);
                    if let Some(edit) = t.text_edit.as_mut() {
                        edit.anchor = (drag.start_anchor.0 + d.0, drag.start_anchor.1 + d.1);
                    }
                    if let Some(dr) = t.edit_drag.as_mut() {
                        dr.moved = true;
                    }
                }
            } else if t.text_box_drag.is_some() {
                apply_text_box_drag(t, &tiles, gg);
            } else if let Some(draft) = t.draft.as_mut() {
                draft.end = gg;
                if matches!(draft.tool, annotate::Tool::Pen | annotate::Tool::Highlighter) {
                    if let Some(&(lx, ly)) = draft.points.last() {
                        if (lx - gg.0).hypot(ly - gg.1) > 1.0 {
                            draft.points.push(gg);
                        }
                    }
                }
            } else if let Some((ann_idx, last)) = t.annot_drag {
                let d = (gg.0 - last.0, gg.1 - last.1);
                if d.0 != 0.0 || d.1 != 0.0 {
                    t.annot_drag = Some((ann_idx, gg));
                    t.move_annotation(ann_idx, d.0, d.1, &tiles);
                }
            } else if let Some(drag) = t.sel_drag {
                match drag {
                    toolbar::SelDrag::Move { last } => {
                        if let Some(sel) = t.selection {
                            let d = (gg.0 - last.0, gg.1 - last.1);
                            let moved = clamp_rect(
                                Rect {
                                    x: sel.x + d.0,
                                    y: sel.y + d.1,
                                    width: sel.width,
                                    height: sel.height,
                                },
                                bounds,
                            );
                            let actually = (moved.x - sel.x, moved.y - sel.y);
                            t.selection = Some(moved);
                            t.sel_drag = Some(toolbar::SelDrag::Move {
                                last: (last.0 + actually.0, last.1 + actually.1),
                            });
                        }
                    }
                    toolbar::SelDrag::Resize { anchor } => {
                        t.selection = Some(clamp_rect(normalize_sel(anchor, gg), bounds));
                    }
                }
            } else if let Some(drag) = session.drag.as_mut() {
                if drag.current != g {
                    drag.current = g;
                }
            }
            shared.send_activity(session.id);
            changed = true;
        }
    }
    if changed {
        notify_views(shared, cx);
    }
}

fn handle_mouse_up(shared: &Rc<Shared>, idx: usize, pos: gpui::Point<gpui::Pixels>, cx: &mut App) {
    let mut outbound: Option<RendererToMain> = None;
    let mut changed = false;
    let mut end_after = false;
    {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.action_sent {
            return;
        }
        let Some(monitor) = session.monitors.get(idx) else {
            return;
        };
        let frame = monitor.frame.clone();
        let g = clamp_global(&session.monitors, local_to_global(&frame, pos));
        if session.mode == Mode::Instant {
            if !session.ready_sent {
                return;
            }
            session.pointer = Some(g);
            let Some(drag) = session.drag.take() else {
                return;
            };
            let rect = normalized_rect(Drag {
                origin: drag.origin,
                current: g,
            });
            let ocr = rect.width >= MIN_SELECTION_PX && rect.height >= MIN_SELECTION_PX;
            session.action_sent = true;
            if !ocr {
                end_after = true;
            }
            outbound = Some(RendererToMain::Action {
                session_id: session.id,
                action: if ocr {
                    Action::Ocr {
                        rect,
                        composite: None,
                    }
                } else {
                    Action::Cancel
                },
            });
            changed = true;
        } else if session.toolbar.enabled {
            if !session.ready_sent {
                return;
            }
            if let Some(hm) = session.toolbar.history.as_ref().map(|h| h.monitor) {
                if hm != idx {
                    return;
                }
            }
            session.pointer = Some(g);
            let gg = clamp_toolbar_point(session, g);
            let bounds = toolbar_bounds(session);
            let tiles = tiles_for(session);
            let drag_rect = session.drag.take().map(|drag| {
                let rect = normalized_rect(Drag {
                    origin: drag.origin,
                    current: g,
                });
                clamp_rect(rect, bounds)
            });
            let t = &mut session.toolbar;
            if let Some(drag) = t.text_rotate_drag.take() {
                if !drag.moved {
                    let rotation = drag.start_rotation + 90.0;
                    if let Some(idx) = drag.idx {
                        t.rotate_text_annotation(idx, rotation, &tiles);
                    } else {
                        t.rotate_text_edit(rotation);
                    }
                }
                if let (Some(idx), Some(before)) = (drag.idx, drag.before) {
                    t.commit_text_resize_history(idx, before);
                }
                changed = true;
            } else if let Some(drag) = t.edit_drag.take() {
                if !drag.moved {
                    let ToolbarState {
                        text_edit, engine, ..
                    } = t;
                    let click_local = {
                        let Some(edit) = text_edit.as_ref() else {
                            return;
                        };
                        let (bw, bh) = edit.text_size(engine);
                        let r = edit.rotation.to_radians();
                        let (s, c) = (r.sin(), r.cos());
                        let cx = bw as f64 / 2.0;
                        let cy = bh as f64 / 2.0;
                        let dx = drag.local.0 as f64 - cx;
                        let dy = drag.local.1 as f64 - cy;
                        let mut ux = dx * c + dy * s;
                        let mut uy = -dx * s + dy * c;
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
                changed = true;
            } else if let Some(drag) = t.text_box_drag.take() {
                if let (Some(idx), Some(before)) = (drag.idx, drag.before) {
                    t.commit_text_resize_history(idx, before);
                }
                changed = true;
            } else if let Some(mut draft) = t.draft.take() {
                draft.end = gg;
                let commit = if matches!(draft.tool, annotate::Tool::Pen | annotate::Tool::Highlighter)
                {
                    if draft.points.last() != Some(&gg) {
                        draft.points.push(gg);
                    }
                    draft.points.len() >= 2
                } else {
                    let bw = (draft.end.0 - draft.start.0).abs();
                    let bh = (draft.end.1 - draft.start.1).abs();
                    bw >= 2.0 || bh >= 2.0
                };
                if commit {
                    let new_idx = t.annotations.len();
                    t.add_annotation(draft, &tiles);
                    t.selected = Some(new_idx);
                }
            } else if t.annot_drag.take().is_some() {
                // 标注拖动结束
            } else if t.sel_drag.take().is_some() {
                if let Some(sel) = t.selection {
                    t.selection = Some(clamp_rect(sel, bounds));
                }
            } else if let Some(rect) = drag_rect {
                t.annotations.clear();
                t.reset_history();
                t.selected = None;
                t.draft = None;
                t.selection = if rect.width >= MIN_SELECTION_PX && rect.height >= MIN_SELECTION_PX {
                    Some(rect)
                } else {
                    None
                };
            }
            changed = true;
        }
    }
    if let Some(msg) = outbound {
        shared.send(&msg);
    }
    if end_after {
        end_session(shared, cx);
        return;
    }
    if changed {
        notify_views(shared, cx);
    }
}

fn handle_escape(shared: &Rc<Shared>, cx: &mut App) {
    let mut outbound: Option<RendererToMain> = None;
    let mut changed = false;
    {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.action_sent || !session.ready_sent {
            return;
        }
        if session.mode == Mode::Instant {
            session.action_sent = true;
            outbound = Some(RendererToMain::Action {
                session_id: session.id,
                action: Action::Cancel,
            });
        } else {
            let tiles = tiles_for(session);
            let t = &mut session.toolbar;
            if t.text_edit.is_some() {
                t.cancel_text_edit();
                changed = true;
            } else if t.confirm_history.is_some() {
                t.confirm_history = None;
                changed = true;
            } else if t.picking {
                t.picking = false;
                changed = true;
            } else if t.draft.is_some() {
                t.draft = None;
                changed = true;
            } else if t.active_tool.is_some() {
                t.active_tool = None;
                changed = true;
            } else if t.selection.is_some() {
                t.selection = None;
                t.annotations.clear();
                t.reset_history();
                t.selected = None;
                t.annot_drag = None;
                t.sel_drag = None;
                let _ = &tiles;
                changed = true;
            } else {
                session.action_sent = true;
                outbound = Some(RendererToMain::Action {
                    session_id: session.id,
                    action: Action::Cancel,
                });
            }
        }
    }
    if let Some(msg) = outbound {
        shared.send(&msg);
        end_session(shared, cx);
        return;
    }
    if changed {
        notify_views(shared, cx);
    }
}

fn handle_key(shared: &Rc<Shared>, event: &KeyDownEvent, cx: &mut App) {
    let key = event.keystroke.key.to_ascii_lowercase();
    let mods = event.keystroke.modifiers;
    let modifier = mods.control || mods.platform;
    let mut execute: Option<Btn> = None;
    let mut changed = false;
    let mut history_req: Option<(SessionId, u64, i32)> = None;
    {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.action_sent || !session.ready_sent {
            return;
        }
        if session.mode == Mode::Instant {
            if key == "escape" || key == "esc" {
                drop(guard);
                handle_escape(shared, cx);
            }
            return;
        }
        let tiles = tiles_for(session);
        let bounds = toolbar_bounds(session);
        let t = &mut session.toolbar;
        if t.text_edit.is_some() {
            let mods_k = text_edit::KeyMods {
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
            let outcome = match t.text_edit.as_mut() {
                Some(edit) => text_edit::on_key(edit, &key, mods_k, clipboard.as_deref()),
                None => text_edit::KeyOutcome::Unhandled,
            };
            match outcome {
                text_edit::KeyOutcome::Changed => changed = true,
                text_edit::KeyOutcome::Commit => {
                    t.finish_text_edit(&tiles);
                    changed = true;
                }
                text_edit::KeyOutcome::Cancel => {
                    t.cancel_text_edit();
                    changed = true;
                }
                text_edit::KeyOutcome::Copy(s) => cx.write_to_clipboard(ClipboardItem::new_string(s)),
                text_edit::KeyOutcome::Cut(s) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(s));
                    changed = true;
                }
                text_edit::KeyOutcome::Unhandled => {}
            }
            if changed {
                drop(guard);
                notify_views(shared, cx);
            }
            return;
        }
        if key == "escape" || key == "esc" {
            drop(guard);
            handle_escape(shared, cx);
            return;
        }
        if modifier {
            match key.as_str() {
                "z" => execute = Some(if mods.shift { Btn::Redo } else { Btn::Undo }),
                "y" => execute = Some(Btn::Redo),
                _ => {}
            }
        } else {
            match key.as_str() {
                "delete" | "backspace" => {
                    if t.delete_selected() {
                        changed = true;
                    }
                }
                "," | "." => {
                    let delta = if key == "," { -1 } else { 1 };
                    if t.action_pending {
                        // 提交中忽略切帧
                    } else if !t.annotations.is_empty() {
                        t.confirm_history = Some(delta);
                        changed = true;
                    } else if !t.history_pending {
                        t.finish_text_edit(&tiles);
                        if t.annotations.is_empty() {
                            t.history_request_id += 1;
                            t.history_pending = true;
                            history_req = Some((session.id, t.history_request_id, delta));
                            t.reset_frame_state();
                            changed = true;
                        } else {
                            t.confirm_history = Some(delta);
                            changed = true;
                        }
                    }
                }
                _ => {
                    if let Some(tool) = annotate::Tool::from_key(&key) {
                        t.finish_text_edit(&tiles);
                        t.active_tool = if t.active_tool == Some(tool) {
                            None
                        } else {
                            Some(tool)
                        };
                        t.picking = false;
                        changed = true;
                    } else if key == "c" {
                        if t.active_tool.is_none() {
                            t.picking = !t.picking;
                            changed = true;
                        }
                    } else if matches!(
                        key.as_str(),
                        "left" | "right" | "up" | "down" | "arrowleft" | "arrowright" | "arrowup" | "arrowdown"
                    ) && t.active_tool.is_none()
                        && !t.picking
                    {
                        if let Some(sel) = t.selection {
                            if let Some((dx, dy)) = match key.as_str() {
                                "left" | "arrowleft" => Some((-1.0, 0.0)),
                                "right" | "arrowright" => Some((1.0, 0.0)),
                                "up" | "arrowup" => Some((0.0, -1.0)),
                                "down" | "arrowdown" => Some((0.0, 1.0)),
                                _ => None,
                            } {
                                let step = if mods.shift { 10.0 } else { 1.0 };
                                let new_sel = Rect {
                                    x: sel.x + dx * step,
                                    y: sel.y + dy * step,
                                    width: sel.width,
                                    height: sel.height,
                                };
                                t.selection = Some(clamp_rect(new_sel, bounds));
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(btn) = execute {
        execute_btn(shared, btn);
        changed = true;
    }
    if let Some((session_id, request_id, delta)) = history_req {
        shared.send(&RendererToMain::History {
            session_id,
            request_id,
            delta,
        });
    }
    if changed {
        notify_views(shared, cx);
    }
}

fn handle_message(shared: &Rc<Shared>, msg: MainToRenderer, cx: &mut App) {
    match msg {
        MainToRenderer::Prepare {
            session_id,
            mode,
            cursor_monitor,
            monitors,
        } => handle_prepare(shared, session_id, mode, cursor_monitor, monitors, cx),
        MainToRenderer::Dismiss { session_id } => {
            let matches = shared
                .session
                .borrow()
                .as_ref()
                .map(|s| s.id == session_id)
                .unwrap_or(false);
            if matches {
                handle_dismiss(shared, cx);
            }
        }
        MainToRenderer::HistoryFrame {
            session_id,
            request_id,
            frame,
        } => {
            let mut changed = false;
            {
                let mut guard = shared.session.borrow_mut();
                let Some(session) = guard.as_mut() else {
                    return;
                };
                if session.id != session_id || session.toolbar.history_request_id != request_id {
                    return;
                }
                session.toolbar.history_pending = false;
                match frame {
                    Some(f) => {
                        let expected = (f.width as usize)
                            .checked_mul(f.height as usize)
                            .and_then(|n| n.checked_mul(4));
                        if expected != Some(f.byte_len) || f.width == 0 || f.height == 0 {
                            session
                                .toolbar
                                .set_toast("历史帧尺寸非法", now_ms());
                        } else {
                            match FrameShm::open(&f.shm_id, f.byte_len) {
                                Ok(shm) => {
                                    let bytes = shm.bytes().to_vec();
                                    let rgba = image::RgbaImage::from_raw(
                                        f.width,
                                        f.height,
                                        bytes.clone(),
                                    );
                                    if let Some(rgba) = rgba {
                                        let image = Arc::new(RenderImage::new(
                                            smallvec::SmallVec::from_vec(vec![image::Frame::new(
                                                rgba,
                                            )]),
                                        ));
                                        let monitor = session.cursor_monitor;
                                        session.toolbar.reset_frame_state();
                                        session.toolbar.history = Some(HistoryView {
                                            image,
                                            pixels: Arc::new(bytes),
                                            width: f.width,
                                            height: f.height,
                                            monitor,
                                        });
                                        changed = true;
                                    } else {
                                        session
                                            .toolbar
                                            .set_toast("历史帧解码失败", now_ms());
                                    }
                                }
                                Err(e) => {
                                    session.toolbar.set_toast(format!("历史帧加载失败: {e}"), now_ms());
                                }
                            }
                        }
                    }
                    None => {
                        session.toolbar.set_toast("没有截图历史", now_ms());
                    }
                }
                changed = true;
            }
            if changed {
                notify_views(shared, cx);
            }
        }
        MainToRenderer::ActionFailed { session_id, message } => {
            let mut changed = false;
            {
                let mut guard = shared.session.borrow_mut();
                let Some(session) = guard.as_mut() else {
                    return;
                };
                if session.id != session_id {
                    return;
                }
                session.toolbar.action_pending = false;
                session.toolbar.clear_pending_shms();
                session.toolbar.set_toast(message, now_ms());
                changed = true;
            }
            if changed {
                notify_views(shared, cx);
            }
        }
        MainToRenderer::Shutdown => cx.quit(),
    }
}

fn sample_pixel(image: &RenderImage, x: i64, y: i64) -> Option<[u8; 3]> {
    let size = image.size(0);
    let w = size.width.0;
    let h = size.height.0;
    if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
        return None;
    }
    let bytes = image.as_bytes(0)?;
    let offset = ((y as usize) * (w as usize) + x as usize) * 4;
    let b = *bytes.get(offset)?;
    let g = *bytes.get(offset + 1)?;
    let r = *bytes.get(offset + 2)?;
    Some([r, g, b])
}

struct ViewSnapshot {
    monitor: Option<MonitorFrame>,
    label: Option<(SharedString, f32, f32)>,
    color_label: Option<(SharedString, f32, f32)>,
}

fn snapshot_for(shared: &Shared, idx: usize) -> ViewSnapshot {
    let guard = shared.session.borrow();
    let Some(session) = guard.as_ref() else {
        return ViewSnapshot {
            monitor: None,
            label: None,
            color_label: None,
        };
    };
    let Some(monitor) = session.monitors.get(idx) else {
        return ViewSnapshot {
            monitor: None,
            label: None,
            color_label: None,
        };
    };
    let frame = monitor.frame.clone();
    let scale = frame.scale.max(0.01) as f32;
    let logical_w = frame.width as f32 / scale;
    let logical_h = frame.height as f32 / scale;
    let selection = if session.mode == Mode::Toolbar {
        session.toolbar.selection.or_else(|| session.drag.map(normalized_rect))
    } else {
        session.drag.map(normalized_rect)
    };
    let pointer = session.pointer;
    let history_active = session.toolbar.history.is_some();

    let mut label = None;
    if let Some(sel) = selection {
        let text = format!(
            "{} × {}",
            sel.width.round() as u32,
            sel.height.round() as u32
        );
        let sel_right = (sel.x + sel.width - frame.x as f64) as f32 / scale;
        let sel_bottom = (sel.y + sel.height - frame.y as f64) as f32 / scale;
        let inside_x = sel_right >= 0.0 && sel_right <= logical_w;
        let inside_y = sel_bottom >= 0.0 && sel_bottom <= logical_h;
        if inside_x && inside_y {
            let mut lx = sel_right + 8.0;
            let mut ly = sel_bottom + 8.0;
            let est_w = 92.0;
            let est_h = 26.0;
            if lx + est_w > logical_w - 8.0 {
                lx = (sel_right - est_w - 8.0).max(8.0);
            }
            if ly + est_h > logical_h - 8.0 {
                ly = (sel_bottom - est_h - 8.0).max(8.0);
            }
            label = Some((text.into(), lx, ly));
        }
    }

    let mut color_label = None;
    if let Some((px, py)) = pointer.filter(|_| !history_active) {
        let local_x = (px - frame.x as f64) as f32 / scale;
        let local_y = (py - frame.y as f64) as f32 / scale;
        if local_x >= 0.0 && local_x <= logical_w && local_y >= 0.0 && local_y <= logical_h {
            let phys_x = ((px - frame.x as f64).round() as i64).clamp(0, frame.width as i64 - 1);
            let phys_y = ((py - frame.y as f64).round() as i64).clamp(0, frame.height as i64 - 1);
            if let Some([r, g, b]) = sample_pixel(&monitor.image, phys_x, phys_y) {
                let hex = format!("#{r:02X}{g:02X}{b:02X}");
                let mag = magnifier_rect(logical_w, logical_h, local_x, local_y);
                let lx = mag.0.clamp(8.0, (logical_w - 110.0).max(8.0));
                let ly = (mag.1 + MAG_SIZE + 8.0).clamp(8.0, (logical_h - 24.0).max(8.0));
                color_label = Some((hex.into(), lx, ly));
            }
        }
    }

    ViewSnapshot {
        monitor: Some(frame),
        label,
        color_label,
    }
}

fn magnifier_rect(logical_w: f32, logical_h: f32, cx: f32, cy: f32) -> (f32, f32) {
    let gap = 20.0;
    let mut x = cx + gap;
    let mut y = cy + gap;
    if x + MAG_SIZE > logical_w - 8.0 {
        x = cx - MAG_SIZE - gap;
    }
    if y + MAG_SIZE > logical_h - 8.0 {
        y = cy - MAG_SIZE - gap;
    }
    (
        x.clamp(8.0, (logical_w - MAG_SIZE - 8.0).max(8.0)),
        y.clamp(8.0, (logical_h - MAG_SIZE - 8.0).max(8.0)),
    )
}

fn rgba_color(rgb: [u8; 3], alpha: f32) -> gpui::Rgba {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    rgba(((rgb[0] as u32) << 24) | ((rgb[1] as u32) << 16) | ((rgb[2] as u32) << 8) | a)
}

fn register_input_listeners(
    window: &mut Window,
    shared: &Rc<Shared>,
    idx: usize,
    focus: &FocusHandle,
) {
    let shared_down = shared.clone();
    let focus_down = focus.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            window.focus(&focus_down, cx);
            handle_mouse_down(&shared_down, idx, event.position, event.modifiers.shift, cx);
        }
    });
    let shared_move = shared.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
        if phase == DispatchPhase::Capture {
            handle_mouse_move(&shared_move, idx, event.position, cx);
        }
    });
    let shared_up = shared.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            handle_mouse_up(&shared_up, idx, event.position, cx);
        }
    });
    let shared_key = shared.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, _window, cx| {
        if phase == DispatchPhase::Bubble {
            handle_key(&shared_key, event, cx);
        }
    });
}

fn paint_draft_preview(
    window: &mut Window,
    origin: gpui::Point<gpui::Pixels>,
    frame: &MonitorFrame,
    a: &annotate::Annotation,
) {
    let scale = frame.scale.max(0.01) as f32;
    let to_local = |x: f64, y: f64| -> gpui::Point<gpui::Pixels> {
        point(
            origin.x + px((x - frame.x as f64) as f32 / scale),
            origin.y + px((y - frame.y as f64) as f32 / scale),
        )
    };
    let color = rgba_color(a.color, a.alpha());
    let width = (a.effective_stroke() / scale).max(1.0);
    match a.tool {
        annotate::Tool::Pen | annotate::Tool::Highlighter => {
            if a.points.len() >= 2 {
                let mut pb = PathBuilder::stroke(px(width));
                pb.move_to(to_local(a.points[0].0, a.points[0].1));
                for &(x, y) in &a.points[1..] {
                    pb.line_to(to_local(x, y));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
        annotate::Tool::Line | annotate::Tool::Arrow => {
            let mut pb = PathBuilder::stroke(px(width));
            pb.move_to(to_local(a.start.0, a.start.1));
            pb.line_to(to_local(a.end.0, a.end.1));
            if a.tool == annotate::Tool::Arrow {
                let p0 = to_local(a.start.0, a.start.1);
                let p1 = to_local(a.end.0, a.end.1);
                let dx = p1.x.as_f32() - p0.x.as_f32();
                let dy = p1.y.as_f32() - p0.y.as_f32();
                let angle = dy.atan2(dx);
                let head = 15.0 * (a.stroke_width.max(3.0) as f32 / 3.0) / scale;
                for sign in [-1.0f32, 1.0] {
                    let ang = angle + sign * std::f32::consts::FRAC_PI_6;
                    pb.move_to(p1);
                    pb.line_to(point(
                        p1.x + px(-head * ang.cos()),
                        p1.y + px(-head * ang.sin()),
                    ));
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        annotate::Tool::Rectangle => {
            let p0 = to_local(a.start.0.min(a.end.0), a.start.1.min(a.end.1));
            let p1 = to_local(a.start.0.max(a.end.0), a.start.1.max(a.end.1));
            let mut pb = PathBuilder::stroke(px(width));
            pb.move_to(p0);
            pb.line_to(point(p1.x, p0.y));
            pb.line_to(p1);
            pb.line_to(point(p0.x, p1.y));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        annotate::Tool::Ellipse => {
            let p0 = to_local(a.start.0.min(a.end.0), a.start.1.min(a.end.1));
            let p1 = to_local(a.start.0.max(a.end.0), a.start.1.max(a.end.1));
            let cx = (p0.x.as_f32() + p1.x.as_f32()) / 2.0;
            let cy = (p0.y.as_f32() + p1.y.as_f32()) / 2.0;
            let rx = (p1.x.as_f32() - p0.x.as_f32()) / 2.0;
            let ry = (p1.y.as_f32() - p0.y.as_f32()) / 2.0;
            if rx >= 0.5 && ry >= 0.5 {
                let mut pb = PathBuilder::stroke(px(width));
                let steps = 64;
                for i in 0..=steps {
                    let t = i as f32 / steps as f32 * std::f32::consts::TAU;
                    let pt = point(px(cx + rx * t.cos()), px(cy + ry * t.sin()));
                    if i == 0 {
                        pb.move_to(pt);
                    } else {
                        pb.line_to(pt);
                    }
                }
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
        annotate::Tool::Mosaic | annotate::Tool::Blur | annotate::Tool::Text => {
            let p0 = to_local(a.start.0.min(a.end.0), a.start.1.min(a.end.1));
            let p1 = to_local(a.start.0.max(a.end.0), a.start.1.max(a.end.1));
            let b = Bounds {
                origin: p0,
                size: size(px((p1.x - p0.x).as_f32().max(2.0)), px((p1.y - p0.y).as_f32().max(2.0))),
            };
            window.paint_quad(fill(b, rgba_color(a.color, 0.25)));
            window.paint_quad(outline(b, color, gpui::BorderStyle::Solid));
        }
    }
}

fn paint_canvas(bounds: Bounds<gpui::Pixels>, shared: &Shared, idx: usize, window: &mut Window) {
    window.paint_quad(fill(bounds, rgb(0x202020)));
    let guard = shared.session.borrow();
    let Some(session) = guard.as_ref() else {
        return;
    };
    let Some(monitor) = session.monitors.get(idx) else {
        return;
    };
    let frame = &monitor.frame;
    let scale = frame.scale.max(0.01) as f32;
    let win_w = bounds.size.width.as_f32();
    let win_h = bounds.size.height.as_f32();
    let origin = bounds.origin;
    let full_bounds = Bounds {
        origin,
        size: size(px(win_w), px(win_h)),
    };
    let history_active = session.toolbar.history.is_some();
    if let Some(h) = &session.toolbar.history {
        if h.monitor == idx {
            let _ = window.paint_image(
                full_bounds,
                full_bounds,
                Corners::default(),
                h.image.clone(),
                0,
                false,
            );
        } else {
            window.paint_quad(fill(full_bounds, rgba(0x000000cc)));
        }
    } else {
        let _ = window.paint_image(
            full_bounds,
            full_bounds,
            Corners::default(),
            monitor.image.clone(),
            0,
            false,
        );
    }

    let dim = rgba(0x00000073);
    let selection = if session.mode == Mode::Toolbar {
        session
            .toolbar
            .selection
            .or_else(|| session.drag.map(normalized_rect))
    } else {
        session.drag.map(normalized_rect)
    };
    let sel_local = selection.map(|rect| {
        let lx = (rect.x - frame.x as f64) as f32 / scale;
        let ly = (rect.y - frame.y as f64) as f32 / scale;
        let lw = rect.width as f32 / scale;
        let lh = rect.height as f32 / scale;
        (lx, ly, lw, lh)
    });

    if let Some((sx, sy, sw, sh)) = sel_local {
        let x0 = sx.clamp(0.0, win_w);
        let y0 = sy.clamp(0.0, win_h);
        let x1 = (sx + sw).clamp(0.0, win_w);
        let y1 = (sy + sh).clamp(0.0, win_h);
        let mut dim_rect = |x: f32, y: f32, w: f32, h: f32| {
            if w > 0.0 && h > 0.0 {
                window.paint_quad(fill(
                    Bounds {
                        origin: point(origin.x + px(x), origin.y + px(y)),
                        size: size(px(w), px(h)),
                    },
                    dim,
                ));
            }
        };
        if session.mode == Mode::Instant || !history_active || sel_local.is_some() {
            dim_rect(0.0, 0.0, win_w, y0);
            dim_rect(0.0, y1, win_w, win_h - y1);
            dim_rect(0.0, y0, x0, y1 - y0);
            dim_rect(x1, y0, win_w - x1, y1 - y0);
        }

        let border = rgb(0x0a84ff);
        let t = 1.5;
        let mut line = |x: f32, y: f32, w: f32, h: f32| {
            if w > 0.0 && h > 0.0 {
                window.paint_quad(fill(
                    Bounds {
                        origin: point(origin.x + px(x), origin.y + px(y)),
                        size: size(px(w), px(h)),
                    },
                    border,
                ));
            }
        };
        if sy >= 0.0 {
            line(x0, y0 - t / 2.0, x1 - x0, t);
        }
        if sy + sh <= win_h {
            line(x0, y1 - t / 2.0, x1 - x0, t);
        }
        if sx >= 0.0 {
            line(x0 - t / 2.0, y0, t, y1 - y0);
        }
        if sx + sw <= win_w {
            line(x1 - t / 2.0, y0, t, y1 - y0);
        }

        if session.toolbar.enabled
            && session.toolbar.selection.is_some()
            && session.toolbar.active_tool.is_none()
            && !session.toolbar.picking
        {
            let hs = 6.0;
            for (cx, cy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
                window.paint_quad(fill(
                    Bounds {
                        origin: point(origin.x + px(cx - hs / 2.0), origin.y + px(cy - hs / 2.0)),
                        size: size(px(hs), px(hs)),
                    },
                    rgb(0xffffff),
                ));
                window.paint_quad(outline(
                    Bounds {
                        origin: point(origin.x + px(cx - hs / 2.0), origin.y + px(cy - hs / 2.0)),
                        size: size(px(hs), px(hs)),
                    },
                    border,
                    gpui::BorderStyle::Solid,
                ));
            }
        }
    } else if !(history_active && session.toolbar.history.as_ref().map(|h| h.monitor) != Some(idx)) {
        window.paint_quad(fill(full_bounds, dim));
    }

    if session.toolbar.enabled {
        let editing_text = session.toolbar.text_edit.as_ref().and_then(|e| e.edit_index);
        for (item_idx, item) in session.toolbar.annotations.iter().enumerate() {
            if editing_text == Some(item_idx) {
                continue;
            }
            if let (Some(image), Some(layer)) = (&item.image, &item.layer) {
                let lx = (layer.x - frame.x as f64) as f32 / scale;
                let ly = (layer.y - frame.y as f64) as f32 / scale;
                let lw = layer.width as f32 / scale;
                let lh = layer.height as f32 / scale;
                let b = Bounds {
                    origin: point(origin.x + px(lx), origin.y + px(ly)),
                    size: size(px(lw), px(lh)),
                };
                let _ = window.paint_image(b, b, Corners::default(), image.clone(), 0, false);
            }
        }
        if let Some(draft) = &session.toolbar.draft {
            paint_draft_preview(window, origin, frame, draft);
        }
        // 文字控制框：编辑中的文字或已选中的文字标注（支持旋转）
        if let Some(tf) = active_text_frame_immutable(session, frame) {
            toolbar::paint_text_frame(window, origin, &tf);
        }
    }

    let show_mag = session.mode == Mode::Instant
        || (session.toolbar.enabled
            && session.toolbar.active_tool.is_none()
            && !session.toolbar.picking
            && !history_active);
    if show_mag {
        if let Some((gx, gy)) = session.pointer {
            let cx = (gx - frame.x as f64) as f32 / scale;
            let cy = (gy - frame.y as f64) as f32 / scale;
            if cx >= 0.0 && cx <= win_w && cy >= 0.0 && cy <= win_h {
                let (mx, my) = magnifier_rect(win_w, win_h, cx, cy);
                let mag_bounds = Bounds {
                    origin: point(origin.x + px(mx), origin.y + px(my)),
                    size: size(px(MAG_SIZE), px(MAG_SIZE)),
                };
                let k = MAG_SIZE / (MAG_SOURCE_PX / scale);
                let img_w = win_w * k;
                let img_h = win_h * k;
                let image_bounds = Bounds {
                    origin: point(
                        origin.x + px(mx + MAG_SIZE / 2.0 - cx * k),
                        origin.y + px(my + MAG_SIZE / 2.0 - cy * k),
                    ),
                    size: size(px(img_w), px(img_h)),
                };
                window.paint_quad(fill(mag_bounds, rgb(0x1c1c1e)));
                let source_img = if history_active {
                    session
                        .toolbar
                        .history
                        .as_ref()
                        .map(|h| h.image.clone())
                } else {
                    Some(monitor.image.clone())
                };
                if let Some(img) = source_img {
                    let _ = window.paint_image(
                        mag_bounds,
                        image_bounds,
                        Corners::default(),
                        img,
                        0,
                        false,
                    );
                }
                let center_x = origin.x + px(mx + MAG_SIZE / 2.0);
                let center_y = origin.y + px(my + MAG_SIZE / 2.0);
                window.paint_quad(fill(
                    Bounds {
                        origin: point(center_x - px(0.5), origin.y + px(my)),
                        size: size(px(1.0), px(MAG_SIZE)),
                    },
                    rgba(0xffffffb3),
                ));
                window.paint_quad(fill(
                    Bounds {
                        origin: point(origin.x + px(mx), center_y - px(0.5)),
                        size: size(px(MAG_SIZE), px(1.0)),
                    },
                    rgba(0xffffffb3),
                ));
                window.paint_quad(outline(mag_bounds, rgb(0xffffff), gpui::BorderStyle::Solid));
            }
        }
    }
}

struct TextOverlay {
    lx: f32,
    ly: f32,
    image: Arc<RenderImage>,
    w: f32,
    h: f32,
}

fn text_edit_overlay(shared: &Shared, idx: usize) -> Option<TextOverlay> {
    let mut guard = shared.session.borrow_mut();
    let session = guard.as_mut()?;
    let frame = session.monitors.get(idx)?.frame.clone();
    let scale = frame.scale.max(0.01) as f32;
    let (lx, ly, style, text, rotation, flip_h, flip_v) = {
        let edit = session.toolbar.text_edit.as_ref()?;
        let lx = (edit.anchor.0 - frame.x as f64) as f32 / scale;
        let ly = (edit.anchor.1 - frame.y as f64) as f32 / scale;
        let logical_w = frame.width as f32 / scale;
        let logical_h = frame.height as f32 / scale;
        if lx < -logical_w || ly < -logical_h || lx > logical_w * 2.0 || ly > logical_h * 2.0 {
            return None;
        }
        (
            lx,
            ly,
            edit.style,
            edit.text.clone(),
            edit.rotation,
            edit.flip_h,
            edit.flip_v,
        )
    };
    // 预览直接用与合图相同的栅格化路径（物理字号），再应用旋转与镜像
    let physical_fs = style.font_size * scale;
    let (tw, th, pixels) = session.toolbar.engine.rasterize(
        &text,
        physical_fs,
        style.font_family,
        style.bold,
        style.italic,
        style.color,
        style.opacity,
    );
    let (pixels, tw, th, dx, dy) =
        annotate::transform_text_bitmap(&pixels, tw, th, rotation, flip_h, flip_v);
    let image = annotate::Layer {
        x: 0.0,
        y: 0.0,
        width: tw,
        height: th,
        pixels,
    }
    .to_image();
    Some(TextOverlay {
        lx: lx + dx as f32 / scale,
        ly: ly + dy as f32 / scale,
        image,
        w: tw as f32 / scale,
        h: th as f32 / scale,
    })
}

fn text_frame_ui(shared: &Shared, idx: usize) -> Option<text_edit::TextBoxFrame> {
    let guard = shared.session.borrow();
    let session = guard.as_ref()?;
    let monitor = session.monitors.get(idx)?;
    active_text_frame_immutable(session, &monitor.frame)
}

fn paint_text_caret(
    bounds: Bounds<gpui::Pixels>,
    shared: &Shared,
    idx: usize,
    window: &mut Window,
) {
    let guard = shared.session.borrow();
    let Some(session) = guard.as_ref() else {
        return;
    };
    let Some(edit) = session.toolbar.text_edit.as_ref() else {
        return;
    };
    let Some(monitor) = session.monitors.get(idx) else {
        return;
    };
    let frame = &monitor.frame;
    let scale = frame.scale.max(0.01) as f32;
    let mut eng = annotate::TextEngine::new();
    let (cx, cy, _, ch) = edit.caret_rect_at(&mut eng, edit.cursor);
    let (bw, bh) = edit.text_size(&mut eng);
    let lx = (edit.anchor.0 - frame.x as f64) as f32 / scale;
    let ly = (edit.anchor.1 - frame.y as f64) as f32 / scale;
    let size = (bw as f64, bh as f64);
    let p0 = text_edit::transform_text_local(
        (cx as f64, cy as f64 + 1.0),
        size,
        edit.rotation,
        edit.flip_h,
        edit.flip_v,
    );
    let p1 = text_edit::transform_text_local(
        (cx as f64, cy as f64 + ch as f64 - 1.0),
        size,
        edit.rotation,
        edit.flip_h,
        edit.flip_v,
    );
    let a = point(
        bounds.origin.x + px(lx + p0.0 as f32),
        bounds.origin.y + px(ly + p0.1 as f32),
    );
    let b = point(
        bounds.origin.x + px(lx + p1.0 as f32),
        bounds.origin.y + px(ly + p1.1 as f32),
    );
    let mut pb = PathBuilder::stroke(px(1.5));
    pb.move_to(a);
    pb.line_to(b);
    let color = rgba_color(edit.style.color, edit.style.opacity.clamp(0.05, 1.0));
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn toast_text(shared: &Shared) -> Option<String> {
    let guard = shared.session.borrow();
    let session = guard.as_ref()?;
    let (msg, at) = session.toolbar.toast.as_ref()?;
    if now_ms().saturating_sub(*at) < 2500 {
        Some(msg.clone())
    } else {
        None
    }
}

struct ToolbarUi {
    layout: toolbar::ToolbarLayout,
    text_edit: Option<TextOverlay>,
    toast: Option<String>,
}

fn toolbar_ui(shared: &Shared, idx: usize) -> Option<ToolbarUi> {
    let layout = {
        let guard = shared.session.borrow();
        let session = guard.as_ref()?;
        if !session.toolbar.enabled {
            return None;
        }
        let frames = monitor_frames(session);
        let owner = toolbar::owner_monitor(session.toolbar.selection, &frames, session.cursor_monitor);
        if owner == idx {
            toolbar::layout(&session.toolbar, &frames, owner)?
        } else {
            return None;
        }
    };
    // 上面的不可变借用必须已释放：text_edit_overlay 需要可变借用 engine 计算候选窗几何
    Some(ToolbarUi {
        layout,
        text_edit: text_edit_overlay(shared, idx),
        toast: toast_text(shared),
    })
}

impl Render for MonitorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        let idx = self.index;

        let snap = snapshot_for(&shared, idx);
        let ui = toolbar_ui(&shared, idx);
        let text_frame = text_frame_ui(&shared, idx);

        let shared_paint = shared.clone();
        let shared_input = shared.clone();
        let this = cx.entity();
        let focus = self.focus_handle.clone();
        let focus_paint = focus.clone();
        let canvas_el = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, window, cx| {
                register_input_listeners(window, &shared_input, idx, &focus_paint);
                window.handle_input(
                    &focus_paint,
                    ElementInputHandler::new(bounds, this.clone()),
                    cx,
                );
                paint_canvas(bounds, &shared_paint, idx, window);
            },
        )
        .size_full();

        let mut root = div().size_full().relative().child(canvas_el);
        if snap.monitor.is_some() {
            if let Some((text, lx, ly)) = snap.label {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(lx))
                        .top(px(ly))
                        .bg(rgb(0x1c1c1e))
                        .text_color(rgb(0xffffff))
                        .text_sm()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .child(text),
                );
            }
            if let Some((text, lx, ly)) = snap.color_label {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(lx))
                        .top(px(ly))
                        .bg(rgb(0x1c1c1e))
                        .text_color(rgb(0xffffff))
                        .text_sm()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .child(text),
                );
            }
        }
        if let Some(ui) = ui {
            let l = &ui.layout;
            let glass = rgba(0xFCFCFDDB);
            let glass_border = rgba(0x00000014);
            root = root.child(
                div()
                    .absolute()
                    .left(px(l.x))
                    .top(px(l.y))
                    .w(px(l.w))
                    .h(px(l.h))
                    .bg(glass)
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(glass_border),
            );
            for (px0, py0, pw, ph) in &l.popover_rects {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(*px0))
                        .top(px(*py0))
                        .w(px(*pw))
                        .h(px(*ph))
                        .bg(glass)
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(glass_border),
                );
            }
            for (lx, ly, text) in &l.decor_labels {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(*lx))
                        .top(px(*ly))
                        .text_size(px(11.5))
                        .text_color(rgb(0x6E6E73))
                        .child(text.clone()),
                );
            }
            let render_box = |b: &toolbar::HitBox| -> gpui::AnyElement {
                if let Some(c) = b.swatch {
                    let size = if b.circle { 22.0f32.min(b.w) } else { b.w };
                    let mut inner = div()
                        .w(px(size))
                        .h(px(size))
                        .bg(rgb(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32))
                        .rounded(px(999.0));
                    inner = if b.active {
                        inner.border_2().border_color(rgb(0x007AFF))
                    } else {
                        inner.border_2().border_color(rgb(0xFFFFFF))
                    };
                    return div()
                        .absolute()
                        .left(px(b.x))
                        .top(px(b.y))
                        .w(px(b.w))
                        .h(px(b.h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(inner)
                        .into_any_element();
                }
                if let Some(dot) = b.dot {
                    let inner = div()
                        .w(px(dot))
                        .h(px(dot))
                        .rounded(px(999.0))
                        .bg(if b.active { rgb(0x007AFF) } else { rgb(0x3A3A3C) });
                    return div()
                        .absolute()
                        .left(px(b.x))
                        .top(px(b.y))
                        .w(px(b.w))
                        .h(px(b.h))
                        .rounded(px(7.0))
                        .bg(if b.active { rgba(0x007AFF1F) } else { rgba(0x00000000) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(inner)
                        .into_any_element();
                }
                if let Some(name) = b.icon {
                    let color = if b.primary || b.active {
                        rgb(0xFFFFFF)
                    } else if b.disabled {
                        rgb(0xC7C7CC)
                    } else {
                        rgb(0x3A3A3C)
                    };
                    let mut el = div()
                        .absolute()
                        .left(px(b.x))
                        .top(px(b.y))
                        .w(px(b.w))
                        .h(px(b.h))
                        .rounded(px(8.0))
                        .flex()
                        .items_center()
                        .justify_center();
                    if b.primary {
                        el = el.bg(rgb(0x007AFF)).gap_1();
                    } else if b.active {
                        el = el.bg(rgb(0x007AFF));
                    }
                    el = el.child(icons::icon(name, if b.primary { 14.0 } else { 16.0 }, color));
                    if !b.label.is_empty() {
                        el = el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(color)
                                .child(b.label.clone()),
                        );
                    }
                    return el.into_any_element();
                }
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
                    .text_size(px(11.5))
                    .text_color(if b.active { rgb(0xFFFFFF) } else { rgb(0x3A3A3C) })
                    .child(b.label.clone());
                if b.active {
                    el = el.bg(rgb(0x007AFF));
                }
                el.into_any_element()
            };
            for b in &l.boxes {
                root = root.child(render_box(b));
            }
            for b in &l.popover_boxes {
                root = root.child(render_box(b));
            }
            if let Some(delta) = shared
                .session
                .borrow()
                .as_ref()
                .and_then(|s| s.toolbar.confirm_history)
            {
                let _ = delta;
                let panel = l
                    .confirm_boxes
                    .iter()
                    .find(|b| b.label == "__panel__")
                    .cloned();
                if let Some(panel) = panel {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(panel.x))
                            .top(px(panel.y))
                            .w(px(panel.w))
                            .h(px(panel.h))
                            .bg(glass)
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(glass_border)
                            .text_color(rgb(0x1C1C1E))
                            .text_size(px(12.0))
                            .px_3()
                            .py_2()
                            .child("切换历史帧将放弃当前标注"),
                    );
                    for b in l.confirm_boxes.iter().filter(|b| b.label != "__panel__") {
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(b.x))
                                .top(px(b.y))
                                .w(px(b.w))
                                .h(px(b.h))
                                .bg(if matches!(b.btn, Btn::ConfirmHistory(true)) { rgb(0x007AFF) } else { rgb(0xE5E5EA) })
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(if matches!(b.btn, Btn::ConfirmHistory(true)) { rgb(0xFFFFFF) } else { rgb(0x1C1C1E) })
                                .text_size(px(12.0))
                                .child(b.label.clone()),
                        );
                    }
                }
            }
            if let Some(ov) = ui.text_edit {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(ov.lx))
                        .top(px(ov.ly))
                        .child(
                            gpui::img(ov.image)
                                .absolute()
                                .left(px(0.0))
                                .top(px(0.0))
                                .w(px(ov.w))
                                .h(px(ov.h)),
                        ),
                );
            }
            if let Some(toast) = ui.toast {
                root = root.child(
                    div().absolute().top(px(14.0)).left(px(0.0)).w_full().flex().justify_center().child(
                        div()
                            .bg(rgba(0x1C1C1E99))
                            .text_color(rgb(0xFFFFFF))
                            .text_size(px(12.5))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(999.0))
                            .child(toast),
                    ),
                );
            }
        }
        if let Some(tf) = &text_frame {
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
        // 光标画在文字预览之上，支持旋转后的斜向绘制
        let shared_caret = shared.clone();
        root = root.child(
            canvas(
                move |bounds, _window, _cx| bounds,
                move |bounds, _prepaint, window, _cx| {
                    paint_text_caret(bounds, &shared_caret, idx, window);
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

impl EntityInputHandler for MonitorView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let guard = self.shared.session.borrow();
        let edit = guard.as_ref()?.toolbar.text_edit.as_ref()?;
        Some(edit.text_for_range(range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let guard = self.shared.session.borrow();
        let edit = guard.as_ref()?.toolbar.text_edit.as_ref()?;
        let (range, reversed) = edit.utf16_selection();
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let guard = self.shared.session.borrow();
        guard.as_ref()?.toolbar.text_edit.as_ref()?.marked.clone()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self.shared.session.borrow_mut().as_mut() {
            if let Some(edit) = session.toolbar.text_edit.as_mut() {
                edit.marked = None;
            }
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
        if let Some(session) = self.shared.session.borrow_mut().as_mut() {
            if let Some(edit) = session.toolbar.text_edit.as_mut() {
                edit.replace(range_utf16, text, None);
            }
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
        if let Some(session) = self.shared.session.borrow_mut().as_mut() {
            if let Some(edit) = session.toolbar.text_edit.as_mut() {
                edit.replace(range_utf16, new_text, new_selected_range);
            }
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<gpui::Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<gpui::Pixels>> {
        let mut guard = self.shared.session.borrow_mut();
        let session = guard.as_mut()?;
        let (frame_x, frame_y, scale) = {
            let monitor = session.monitors.get(self.index)?;
            (
                monitor.frame.x as f64,
                monitor.frame.y as f64,
                monitor.frame.scale.max(0.01) as f32,
            )
        };
        let edit = session.toolbar.text_edit.as_ref()?;
        let lx = (edit.anchor.0 - frame_x) as f32 / scale;
        let ly = (edit.anchor.1 - frame_y) as f32 / scale;
        let rect = edit.range_rect(&mut session.toolbar.engine, range_utf16);
        let (bw, bh) = edit.text_size(&mut session.toolbar.engine);
        let center = text_edit::transform_text_local(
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
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let mut guard = self.shared.session.borrow_mut();
        let session = guard.as_mut()?;
        let (frame_x, frame_y, scale) = {
            let monitor = session.monitors.get(self.index)?;
            (
                monitor.frame.x as f64,
                monitor.frame.y as f64,
                monitor.frame.scale.max(0.01) as f32,
            )
        };
        let edit = session.toolbar.text_edit.as_ref()?;
        let lx = (edit.anchor.0 - frame_x) as f32 / scale;
        let ly = (edit.anchor.1 - frame_y) as f32 / scale;
        let rx = point.x.as_f32() - lx;
        let ry = point.y.as_f32() - ly;
        let (bw, bh) = edit.text_size(&mut session.toolbar.engine);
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
            &mut session.toolbar.engine,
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
        if let Some(session) = self.shared.session.borrow_mut().as_mut() {
            if let Some(edit) = session.toolbar.text_edit.as_mut() {
                let len = edit.utf16_len();
                edit.selection_anchor = range_utf16.start.min(len);
                edit.cursor = range_utf16.end.min(len);
            }
        }
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let guard = self.shared.session.borrow();
        Some(guard.as_ref()?.toolbar.text_edit.as_ref()?.utf16_len())
    }
}

enum Incoming {
    Msg(MainToRenderer),
    ParseError(String),
    Closed,
}

/// 宿主通过同一可执行文件带子命令重启自身来承载 GPUI；返回 false 表示不是渲染器模式。
pub fn run(args: Vec<String>) -> bool {
    match args.get(1).map(|s| s.as_str()) {
        Some("pin") => {
            pin::run(args);
            return true;
        }
        Some("scroll") => {
            scroll::run(args);
            return true;
        }
        Some("main") => {
            main_window::run();
            return true;
        }
        Some("overlay") => {}
        _ => return false,
    }
    let (tx, rx) = smol::channel::unbounded::<Incoming>();

    // stdin 读取放到后台线程，GPUI 主线程通过通道接收会话消息
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        loop {
            match read_msg::<MainToRenderer>(&mut reader) {
                Ok(Some(msg)) => {
                    if tx.send_blocking(Incoming::Msg(msg)).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = tx.send_blocking(Incoming::Closed);
                    break;
                }
                Err(e) => {
                    let _ = tx.send_blocking(Incoming::ParseError(e.to_string()));
                    break;
                }
            }
        }
    });

    application().run(move |cx: &mut App| {
        let shared = Rc::new(Shared {
            session: RefCell::new(None),
            views: RefCell::new(Vec::new()),
            handles: RefCell::new(Vec::new()),
            #[cfg(target_os = "macos")]
            window_ptrs: RefCell::new(Vec::new()),
            geometry: RefCell::new(None),
            writer: Mutex::new(BufWriter::new(std::io::stdout())),
            last_active_ms: Arc::new(AtomicU64::new(now_ms())),
            last_activity_sent_ms: AtomicU64::new(0),
            in_session: Arc::new(AtomicBool::new(false)),
        });
        let shared_loop = shared.clone();
        cx.spawn(async move |cx| {
            while let Ok(incoming) = rx.recv().await {
                let shared_handle = shared.clone();
                let closed = matches!(incoming, Incoming::Closed);
                cx.update(move |cx| match incoming {
                    Incoming::Msg(msg) => handle_message(&shared_handle, msg, cx),
                    Incoming::ParseError(message) => shared_handle.send(&RendererToMain::Error {
                        session_id: None,
                        message: format!("控制通道解析失败: {message}"),
                    }),
                    Incoming::Closed => cx.quit(),
                });
                if closed {
                    break;
                }
            }
        })
        .detach();

        let last_active = shared_loop.last_active_ms.clone();
        let in_session = shared_loop.in_session.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let active = in_session.load(Ordering::SeqCst);
            let last = last_active.load(Ordering::SeqCst);
            if !active && now_ms().saturating_sub(last) >= WARM_IDLE.as_millis() as u64 {
                std::process::exit(0);
            }
        });
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_rect_handles_reverse_drag() {
        let r = normalized_rect(Drag {
            origin: (300.0, 200.0),
            current: (100.0, 50.0),
        });
        assert_eq!(
            r,
            Rect {
                x: 100.0,
                y: 50.0,
                width: 200.0,
                height: 150.0
            }
        );
    }

    #[test]
    fn local_to_global_uses_monitor_scale_and_origin() {
        let frame = MonitorFrame {
            index: 1,
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 2.0,
            shm_id: String::new(),
            byte_len: 0,
        };
        let pos = point(px(10.0), px(20.0));
        assert_eq!(local_to_global(&frame, pos), (1940.0, 40.0));
    }

    #[test]
    fn clamp_global_stays_inside_monitor_union() {
        let monitors = vec![
            MonitorData {
                frame: MonitorFrame {
                    index: 0,
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 100,
                    scale: 1.0,
                    shm_id: String::new(),
                    byte_len: 0,
                },
                image: test_image(4, 4),
            },
            MonitorData {
                frame: MonitorFrame {
                    index: 1,
                    x: 100,
                    y: 0,
                    width: 100,
                    height: 100,
                    scale: 1.0,
                    shm_id: String::new(),
                    byte_len: 0,
                },
                image: test_image(4, 4),
            },
        ];
        assert_eq!(clamp_global(&monitors, (-5.0, 150.0)), (0.0, 100.0));
        assert_eq!(clamp_global(&monitors, (400.0, -20.0)), (200.0, 0.0));
    }

    #[test]
    fn magnifier_flips_and_clamps_near_edges() {
        let (x, y) = magnifier_rect(1000.0, 800.0, 100.0, 100.0);
        assert_eq!((x, y), (120.0, 120.0));
        let (x, y) = magnifier_rect(1000.0, 800.0, 950.0, 750.0);
        assert!(x + MAG_SIZE <= 1000.0 && y + MAG_SIZE <= 800.0);
        assert!(x >= 8.0 && y >= 8.0);
        let (x, y) = magnifier_rect(80.0, 80.0, 40.0, 40.0);
        assert_eq!((x, y), (8.0, 8.0));
    }

    fn test_image(w: u32, h: u32) -> Arc<RenderImage> {
        let mut bytes = vec![0u8; (w * h * 4) as usize];
        // 左上角像素 BGRA = (0x33, 0x22, 0x11, 0xFF) -> RGB #112233
        bytes[0] = 0x33;
        bytes[1] = 0x22;
        bytes[2] = 0x11;
        bytes[3] = 0xFF;
        let buffer = image::RgbaImage::from_raw(w, h, bytes).unwrap();
        Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
            image::Frame::new(buffer),
        ])))
    }

    #[test]
    fn sample_pixel_reads_bgra_as_rgb() {
        let image = test_image(2, 2);
        assert_eq!(sample_pixel(&image, 0, 0), Some([0x11, 0x22, 0x33]));
        assert_eq!(sample_pixel(&image, -1, 0), None);
        assert_eq!(sample_pixel(&image, 2, 0), None);
    }

    #[test]
    fn toolbar_render_path_does_not_nest_session_borrows() {
        let frame = MonitorFrame {
            index: 0,
            x: 0,
            y: 0,
            width: 200,
            height: 200,
            scale: 1.0,
            shm_id: String::new(),
            byte_len: 0,
        };
        let mut toolbar = ToolbarState::new(true);
        toolbar.selection = Some(Rect {
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 80.0,
        });
        let style = toolbar.style;
        toolbar.text_edit = Some(toolbar::TextEdit::new((20.0, 20.0), 1.0, style, None));
        let session = Session {
            id: 1,
            mode: Mode::Toolbar,
            monitors: vec![MonitorData {
                frame,
                image: test_image(1, 1),
            }],
            cursor_monitor: 0,
            drag: None,
            pointer: None,
            action_sent: false,
            presented: vec![false],
            ready_sent: true,
            toolbar,
        };
        let shared = Shared {
            session: RefCell::new(Some(session)),
            views: RefCell::new(Vec::new()),
            handles: RefCell::new(Vec::new()),
            #[cfg(target_os = "macos")]
            window_ptrs: RefCell::new(Vec::new()),
            geometry: RefCell::new(None),
            writer: Mutex::new(BufWriter::new(std::io::stdout())),
            last_active_ms: Arc::new(AtomicU64::new(now_ms())),
            last_activity_sent_ms: AtomicU64::new(0),
            in_session: Arc::new(AtomicBool::new(false)),
        };
        let ui = toolbar_ui(&shared, 0).expect("toolbar layout should render");
        assert!(ui.text_edit.is_some());
    }
}
