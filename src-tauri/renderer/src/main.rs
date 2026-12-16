use gpui::{
    canvas, div, fill, outline, point, prelude::*, px, rgb, rgba, size, App, Bounds, Context,
    Corners, DispatchPhase, Entity, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Render, RenderImage, SharedString, Window, WindowBounds, WindowKind,
    WindowOptions,
};
use gpui_platform::application;
use overlay_proto::{
    read_msg, write_msg, Action, FrameShm, MainToRenderer, Mode, MonitorFrame, Rect,
    RendererToMain, SessionId,
};
use std::cell::RefCell;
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
    monitors: Vec<MonitorData>,
    cursor_monitor: usize,
    drag: Option<Drag>,
    pointer: Option<(f64, f64)>,
    action_sent: bool,
    presented: Vec<bool>,
    ready_sent: bool,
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
    if mode != Mode::Instant {
        return Err("当前版本仅支持 instant 模式的 GPUI 覆盖层".to_string());
    }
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
        monitors,
        cursor_monitor,
        drag: None,
        pointer: None,
        action_sent: false,
        presented,
        ready_sent: false,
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
            let opened = cx
                .open_window(options, move |window, cx| {
                    configure_macos_overlay(window);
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
        let _ = cx.update(move |cx| notify_views(&shared_notify, cx));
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
                        handle_mouse_down(&shared_smoke, 0, point(px(60.0), px(60.0)), cx);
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

fn handle_mouse_down(
    shared: &Rc<Shared>,
    idx: usize,
    pos: gpui::Point<gpui::Pixels>,
    cx: &mut App,
) {
    let changed = {
        let mut guard = shared.session.borrow_mut();
        let Some(session) = guard.as_mut() else {
            return;
        };
        if session.action_sent || !session.ready_sent || session.drag.is_some() {
            return;
        }
        let Some(monitor) = session.monitors.get(idx) else {
            return;
        };
        let g = clamp_global(&session.monitors, local_to_global(&monitor.frame, pos));
        session.drag = Some(Drag {
            origin: g,
            current: g,
        });
        session.pointer = Some(g);
        shared.send_activity(session.id);
        true
    };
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
    let changed = {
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
        let g = clamp_global(&session.monitors, local_to_global(&monitor.frame, pos));
        session.pointer = Some(g);
        let mut changed = false;
        if let Some(drag) = session.drag.as_mut() {
            if drag.current != g {
                drag.current = g;
                changed = true;
            }
        } else {
            changed = true;
        }
        if changed {
            shared.send_activity(session.id);
        }
        changed
    };
    if changed {
        notify_views(shared, cx);
    }
}

fn handle_mouse_up(shared: &Rc<Shared>, idx: usize, pos: gpui::Point<gpui::Pixels>, cx: &mut App) {
    let action = {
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
        let g = clamp_global(&session.monitors, local_to_global(&monitor.frame, pos));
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
        Some(if ocr {
            RendererToMain::Action {
                session_id: session.id,
                action: Action::Ocr(rect),
            }
        } else {
            RendererToMain::Action {
                session_id: session.id,
                action: Action::Cancel,
            }
        })
    };
    if let Some(msg) = action {
        shared.send(&msg);
        end_session(shared, cx);
    }
}

fn handle_escape(shared: &Rc<Shared>, cx: &mut App) {
    let session_id = {
        let guard = shared.session.borrow();
        guard.as_ref().filter(|s| !s.action_sent).map(|s| s.id)
    };
    if let Some(session_id) = session_id {
        shared.send(&RendererToMain::Action {
            session_id,
            action: Action::Cancel,
        });
        end_session(shared, cx);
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
    let selection = session.drag.map(normalized_rect);
    let pointer = session.pointer;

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
    if let Some((px, py)) = pointer {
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

fn register_input_listeners(window: &mut Window, shared: &Rc<Shared>, idx: usize) {
    let shared_down = shared.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, _window, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            handle_mouse_down(&shared_down, idx, event.position, cx);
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
        if phase == DispatchPhase::Bubble
            && (event.keystroke.key == "escape" || event.keystroke.key == "esc")
        {
            handle_escape(&shared_key, cx);
        }
    });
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
    let _ = window.paint_image(
        full_bounds,
        full_bounds,
        Corners::default(),
        monitor.image.clone(),
        0,
        false,
    );

    let dim = rgba(0x00000073);
    let sel_local = session.drag.map(|drag| {
        let rect = normalized_rect(drag);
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
        dim_rect(0.0, 0.0, win_w, y0);
        dim_rect(0.0, y1, win_w, win_h - y1);
        dim_rect(0.0, y0, x0, y1 - y0);
        dim_rect(x1, y0, win_w - x1, y1 - y0);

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
    } else {
        window.paint_quad(fill(full_bounds, dim));
    }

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
            let _ = window.paint_image(
                mag_bounds,
                image_bounds,
                Corners::default(),
                monitor.image.clone(),
                0,
                false,
            );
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

impl Render for MonitorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        let idx = self.index;

        let snap = snapshot_for(&shared, idx);

        let shared_paint = shared.clone();
        let shared_input = shared.clone();
        let canvas_el = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, window, _cx| {
                register_input_listeners(window, &shared_input, idx);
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
        let _ = &mut **cx;
        root
    }
}

enum Incoming {
    Msg(MainToRenderer),
    ParseError(String),
    Closed,
}

fn main() {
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
}
