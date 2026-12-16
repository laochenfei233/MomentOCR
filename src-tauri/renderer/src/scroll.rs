use gpui::{
    canvas, div, point, prelude::*, px, rgb, rgba, size, App, Bounds, Context, Corners,
    DispatchPhase, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, Render,
    RenderImage, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use gpui_platform::application;
use overlay_proto::{read_msg, write_msg, MainToScroll, ScrollToMain};
use std::cell::RefCell;
use std::io::{BufReader, BufWriter};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

const HUD_W: f32 = 240.0;
const HUD_H: f32 = 340.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HudBtn {
    Save,
    Copy,
    Pin,
    Ocr,
    Auto,
}

struct ScrollUi {
    mode: String,
    auto_supported: bool,
    frames: u32,
    width: u32,
    height: u32,
    note: Option<String>,
    local_error: Option<String>,
    inset_color: [u8; 3],
    insets_logical: [f32; 4],
    preview_version: u64,
    preview: Option<std::sync::Arc<RenderImage>>,
    hidden: bool,
    writer: Mutex<BufWriter<std::io::Stdout>>,
    hud_view: Option<Entity<HudView>>,
    frame_view: Option<Entity<FrameView>>,
    #[cfg(target_os = "macos")]
    frame_ptr: Option<*mut objc2::runtime::AnyObject>,
    #[cfg(target_os = "macos")]
    hud_ptr: Option<*mut objc2::runtime::AnyObject>,
    last_bounds: Option<(i32, i32, u32, u32)>,
    scale: f32,
}

impl ScrollUi {
    fn send(&self, msg: &ScrollToMain) {
        if let Ok(mut w) = self.writer.lock() {
            let _ = write_msg(&mut *w, msg);
        }
    }

    fn mode_label(&self) -> &'static str {
        match self.mode.as_str() {
            "manual" => "手动滚动中",
            "auto" => "自动滚动中",
            "bottom" => "已到底部",
            "max_height" => "已达上限",
            _ => "手动滚动中",
        }
    }
}

fn mode_color(mode: &str) -> [u8; 3] {
    match mode {
        "auto" => [0x34, 0xC7, 0x59],
        "bottom" | "max_height" => [0xFF, 0x95, 0x00],
        _ => [0x00, 0x7A, 0xFF],
    }
}

#[cfg(target_os = "macos")]
fn macos_ns_window(window: &Window) -> Option<*mut objc2::runtime::AnyObject> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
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
            None
        } else {
            Some(ns_window)
        }
    }
}

#[cfg(target_os = "macos")]
fn configure_ns_frame(ptr: *mut objc2::runtime::AnyObject) {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    // SAFETY: ptr 来自存活窗口
    unsafe {
        let _: () = msg_send![ptr, setStyleMask: 0usize];
        let _: () = msg_send![ptr, setLevel: 25i64];
        let _: () = msg_send![ptr, setCollectionBehavior: (1usize | (1usize << 8))];
        let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
        let _: () = msg_send![ptr, setOpaque: Bool::NO];
        let _: () = msg_send![ptr, setHasShadow: Bool::NO];
        let _: () = msg_send![ptr, setIgnoresMouseEvents: Bool::YES];
        let _: () = msg_send![ptr, orderFront: std::ptr::null_mut::<AnyObject>()];
    }
}

#[cfg(target_os = "macos")]
fn configure_ns_hud(ptr: *mut objc2::runtime::AnyObject) {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    // SAFETY: ptr 来自存活窗口
    unsafe {
        let _: () = msg_send![ptr, setStyleMask: 0usize];
        let _: () = msg_send![ptr, setLevel: 25i64];
        let _: () = msg_send![ptr, setCollectionBehavior: (1usize | (1usize << 8))];
        let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
        let _: () = msg_send![ptr, setOpaque: Bool::NO];
        let _: () = msg_send![ptr, setHasShadow: Bool::YES];
        let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
    }
}

#[cfg(target_os = "macos")]
fn order_window(ptr: *mut objc2::runtime::AnyObject, visible: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    // SAFETY: ptr 来自存活窗口
    unsafe {
        if visible {
            let _: () = msg_send![ptr, orderFront: std::ptr::null_mut::<AnyObject>()];
        } else {
            let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
        }
    }
}

struct FrameView {
    shared: Rc<RefCell<ScrollUi>>,
}

fn paint_frame(bounds: Bounds<gpui::Pixels>, shared: &Rc<RefCell<ScrollUi>>, window: &mut Window) {
    let st = shared.borrow();
    let win_w = bounds.size.width.as_f32();
    let win_h = bounds.size.height.as_f32();
    let _ = HUD_W;
    let insets = st.insets_logical;
    let [top, right, bottom, left] = insets;
    let color = rgb(
        ((st.inset_color[0] as u32) << 16)
            | ((st.inset_color[1] as u32) << 8)
            | st.inset_color[2] as u32,
    );
    let o = bounds.origin;
    let mut strip = |x: f32, y: f32, w: f32, h: f32| {
        if w > 0.0 && h > 0.0 {
            window.paint_quad(gpui::fill(
                Bounds {
                    origin: point(o.x + px(x), o.y + px(y)),
                    size: size(px(w), px(h)),
                },
                color,
            ));
        }
    };
    strip(0.0, 0.0, win_w, top);
    strip(win_w - right, 0.0, right, win_h);
    strip(0.0, win_h - bottom, win_w, bottom);
    strip(0.0, 0.0, left, win_h);
}

impl Render for FrameView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, window, _cx| {
                paint_frame(bounds, &shared, window);
            },
        )
        .size_full()
    }
}

struct HudView {
    shared: Rc<RefCell<ScrollUi>>,
    focus: FocusHandle,
}

fn hud_buttons() -> Vec<(f32, f32, f32, f32, HudBtn, &'static str)> {
    let y = HUD_H - 10.0 - 28.0;
    let mut v = Vec::new();
    let mut x = 10.0;
    for (btn, label) in [
        (HudBtn::Save, "保存"),
        (HudBtn::Copy, "复制"),
        (HudBtn::Pin, "贴图"),
        (HudBtn::Ocr, "识别"),
    ] {
        v.push((x, y, 34.0, 28.0, btn, label));
        x += 36.0;
    }
    v.push((HUD_W - 10.0 - 52.0, y, 52.0, 28.0, HudBtn::Auto, "自动"));
    v
}

impl HudView {
    fn handle_down(
        shared: &Rc<RefCell<ScrollUi>>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut App,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        let pos = (event.position.x.as_f32(), event.position.y.as_f32());
        let hit = hud_buttons().into_iter().find(|(x, y, w, h, _, _)| {
            pos.0 >= *x && pos.1 >= *y && pos.0 <= *x + *w && pos.1 <= *y + *h
        });
        if let Some((_, _, _, _, btn, _)) = hit {
            let st = shared.borrow();
            if btn == HudBtn::Auto && !st.auto_supported {
                return;
            }
            match btn {
                HudBtn::Save => st.send(&ScrollToMain::Finish {
                    action: "save".to_string(),
                }),
                HudBtn::Copy => st.send(&ScrollToMain::Finish {
                    action: "copy".to_string(),
                }),
                HudBtn::Pin => st.send(&ScrollToMain::Finish {
                    action: "pin".to_string(),
                }),
                HudBtn::Ocr => st.send(&ScrollToMain::Finish {
                    action: "ocr".to_string(),
                }),
                HudBtn::Auto => {
                    let enabled = st.mode != "auto";
                    if st.auto_supported && st.mode != "max_height" {
                        st.send(&ScrollToMain::ToggleAuto { enabled });
                    }
                }
            }
            let _ = cx;
        } else {
            window.start_window_move();
        }
    }

    fn handle_key(shared: &Rc<RefCell<ScrollUi>>, event: &KeyDownEvent, cx: &mut App) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if key == "escape" || key == "esc" {
            shared.borrow().send(&ScrollToMain::Cancel);
            let _ = cx;
        } else if key == "enter" {
            let st = shared.borrow();
            if st.auto_supported && st.mode != "max_height" {
                st.send(&ScrollToMain::ToggleAuto {
                    enabled: st.mode != "auto",
                });
            }
        }
    }
}

impl Render for HudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        let shared_input = shared.clone();
        let focus = self.focus.clone();
        let canvas_el = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, window, _cx| {
                register_hud_listeners(window, &shared_input, &focus);
                paint_hud_canvas(bounds, &shared_input, window);
            },
        )
        .size_full();

        let st = shared.borrow();
        let mode_color = mode_color(&st.mode);
        let mode_rgb = rgb(
            ((mode_color[0] as u32) << 16) | ((mode_color[1] as u32) << 8) | mode_color[2] as u32,
        );
        let is_auto = st.mode == "auto";
        let mut root = div()
            .size_full()
            .relative()
            .bg(rgba(0xF2F2F7F2))
            .rounded(px(10.0))
            .child(canvas_el);
        // 状态行
        root = root.child(
            div()
                .absolute()
                .left(px(10.0))
                .top(px(8.0))
                .w(px(220.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(12.0))
                .child(
                    div()
                        .text_color(mode_rgb)
                        .child(st.mode_label().to_string()),
                )
                .child(
                    div()
                        .text_color(rgb(0x6E6E73))
                        .text_size(px(11.0))
                        .child(format!(
                            "{} 帧 · {}×{}",
                            st.frames, st.width, st.height
                        )),
                ),
        );
        // 提示行
        let (tip, tip_color) = if let Some(err) = &st.local_error {
            (err.clone(), rgb(0xB3261E))
        } else if let Some(note) = &st.note {
            (note.clone(), rgb(0x9A5B00))
        } else if is_auto {
            (
                "移开鼠标或点暂停可随时停止".to_string(),
                rgb(0x6E6E73),
            )
        } else {
            ("Enter 自动滚动 · Esc 取消".to_string(), rgb(0x6E6E73))
        };
        root = root.child(
            div()
                .absolute()
                .left(px(10.0))
                .top(px(30.0))
                .w(px(220.0))
                .h(px(16.0))
                .text_size(px(11.0))
                .text_color(tip_color)
                .child(tip),
        );
        // 按钮行
        for (x, y, w, h, btn, label) in hud_buttons() {
            if btn == HudBtn::Auto && !st.auto_supported {
                continue;
            }
            let active = btn == HudBtn::Auto && is_auto;
            let bg = if active { rgb(0x34C759) } else { rgb(0xE5E5EA) };
            let fg = if active { rgb(0xFFFFFF) } else { rgb(0x1C1C1E) };
            let text = match btn {
                HudBtn::Auto => {
                    if is_auto {
                        "暂停".to_string()
                    } else {
                        label.to_string()
                    }
                }
                _ => label.to_string(),
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .bg(bg)
                    .rounded_sm()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(fg)
                    .text_size(px(12.0))
                    .child(text),
            );
        }
        drop(st);
        let _ = window;
        let _ = &mut **cx;
        root
    }
}

fn register_hud_listeners(window: &mut Window, shared: &Rc<RefCell<ScrollUi>>, focus: &FocusHandle) {
    let shared_down = shared.clone();
    let focus_down = focus.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        window.focus(&focus_down, cx);
        HudView::handle_down(&shared_down, event, window, cx);
    });
    let shared_key = shared.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, _window, cx| {
        if phase == DispatchPhase::Bubble {
            HudView::handle_key(&shared_key, event, cx);
        }
    });
}

fn paint_hud_canvas(bounds: Bounds<gpui::Pixels>, shared: &Rc<RefCell<ScrollUi>>, window: &mut Window) {
    let st = shared.borrow();
    let o = bounds.origin;
    let box_bounds = Bounds {
        origin: point(o.x + px(10.0), o.y + px(56.0)),
        size: size(px(220.0), px(222.0)),
    };
    window.paint_quad(gpui::fill(box_bounds, rgba(0x0000000B)));
    window.paint_quad(gpui::outline(
        box_bounds,
        rgba(0x00000010),
        gpui::BorderStyle::Solid,
    ));
    if let Some(preview) = &st.preview {
        let img_size = preview.size(0);
        let img_w = img_size.width.0.max(1) as f32;
        let img_h = img_size.height.0.max(1) as f32;
        let scale = 220.0 / img_w;
        let scaled_h = img_h * scale;
        let img_origin = point(
            box_bounds.origin.x,
            box_bounds.origin.y + px((222.0 - scaled_h).max(0.0)),
        );
        let image_bounds = Bounds {
            origin: img_origin,
            size: size(px(220.0), px(scaled_h)),
        };
        let _ = window.paint_image(
            box_bounds,
            image_bounds,
            Corners::default(),
            preview.clone(),
            0,
            false,
        );
    }
}

enum Incoming {
    Msg(MainToScroll),
    Closed,
}

pub fn run(args: Vec<String>) {
    let num = |i: usize, d: f32| -> f32 {
        args.get(i)
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(d)
    };
    // scroll fx fy fw fh top right bottom left hx hy hw hh scale
    let fx = num(2, 0.0);
    let fy = num(3, 0.0);
    let fw = num(4, 100.0);
    let fh = num(5, 100.0);
    let insets_px = [num(6, 0.0), num(7, 0.0), num(8, 0.0), num(9, 0.0)];
    let hx = num(10, 100.0);
    let hy = num(11, 100.0);
    let hw = num(12, 240.0);
    let hh = num(13, 340.0);
    let scale = num(14, 1.0).max(0.5);
    let logical = move |v: f32| v / scale;

    let state = Rc::new(RefCell::new(ScrollUi {
        mode: "manual".to_string(),
        auto_supported: false,
        frames: 0,
        width: 0,
        height: 0,
        note: None,
        local_error: None,
        inset_color: mode_color("manual"),
        insets_logical: [
            logical(insets_px[0]),
            logical(insets_px[1]),
            logical(insets_px[2]),
            logical(insets_px[3]),
        ],
        preview_version: 0,
        preview: None,
        hidden: false,
        writer: Mutex::new(BufWriter::new(std::io::stdout())),
        hud_view: None,
        frame_view: None,
        #[cfg(target_os = "macos")]
        frame_ptr: None,
        #[cfg(target_os = "macos")]
        hud_ptr: None,
        last_bounds: None,
        scale,
    }));

    let (tx, rx) = smol::channel::unbounded::<Incoming>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        loop {
            match read_msg::<MainToScroll>(&mut reader) {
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
    });

    application().run(move |cx: &mut App| {
        let state_main = state.clone();
        cx.spawn(async move |cx| {
            let frame_opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(logical(fx)), px(logical(fy))),
                    size: size(px(logical(fw)), px(logical(fh))),
                })),
                titlebar: None,
                focus: false,
                show: true,
                kind: WindowKind::Normal,
                is_movable: false,
                app_owns_titlebar_drag: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let frame_shared = state_main.clone();
            let _ = cx
                .open_window(frame_opts, move |window, cx| {
                    let view = cx.new(|_| FrameView {
                        shared: frame_shared.clone(),
                    });
                    frame_shared.borrow_mut().frame_view = Some(view.clone());
                    #[cfg(target_os = "macos")]
                    {
                        if let Some(ptr) = macos_ns_window(window) {
                            frame_shared.borrow_mut().frame_ptr = Some(ptr);
                            configure_ns_frame(ptr);
                        }
                    }
                    let _ = window;
                    view
                })
                .await;

            let hud_opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(logical(hx)), px(logical(hy))),
                    size: size(px(logical(hw)), px(logical(hh))),
                })),
                titlebar: None,
                focus: true,
                show: true,
                kind: WindowKind::Normal,
                is_movable: true,
                app_owns_titlebar_drag: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let hud_shared = state_main.clone();
            let hud_handle = cx
                .open_window(hud_opts, move |window, cx| {
                    let view = cx.new(|cx| HudView {
                        shared: hud_shared.clone(),
                        focus: cx.focus_handle(),
                    });
                    hud_shared.borrow_mut().hud_view = Some(view.clone());
                    let fh = view.read(cx).focus.clone();
                    window.focus(&fh, cx);
                    #[cfg(target_os = "macos")]
                    {
                        if let Some(ptr) = macos_ns_window(window) {
                            hud_shared.borrow_mut().hud_ptr = Some(ptr);
                            configure_ns_hud(ptr);
                        }
                    }
                    view
                })
                .await
                .ok();

            state_main.borrow().send(&ScrollToMain::Ready);

            if let Some(handle) = hud_handle {
                let state_timer = state_main.clone();
                cx.spawn(async move |cx| loop {
                    smol::Timer::after(Duration::from_millis(150)).await;
                    let st = state_timer.clone();
                    let alive = handle
                        .update(cx, move |_, window, _| {
                            let b = window.bounds();
                            let mut s = st.borrow_mut();
                            let sc = s.scale;
                            let x = (b.origin.x.as_f32() * sc).round() as i32;
                            let y = (b.origin.y.as_f32() * sc).round() as i32;
                            let w = (b.size.width.as_f32() * sc).round() as u32;
                            let h = (b.size.height.as_f32() * sc).round() as u32;
                            let bounds = (x, y, w, h);
                            if s.last_bounds != Some(bounds) {
                                s.last_bounds = Some(bounds);
                                s.send(&ScrollToMain::HudBounds {
                                    x,
                                    y,
                                    width: w,
                                    height: h,
                                });
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                })
                .detach();
            }

            while let Ok(incoming) = rx.recv().await {
                let closed = matches!(incoming, Incoming::Closed);
                let st = state_main.clone();
                cx.update(move |cx| match incoming {
                    Incoming::Msg(msg) => match msg {
                        MainToScroll::State {
                            state,
                            preview_path,
                        } => {
                            let mut s = st.borrow_mut();
                            s.mode = state.mode.clone();
                            s.auto_supported = state.auto_supported;
                            s.frames = state.frames;
                            s.width = state.width;
                            s.height = state.height;
                            s.note = state.note.clone();
                            s.local_error = None;
                            s.inset_color = mode_color(&state.mode);
                            if let Some(path) = preview_path {
                                if let Ok(img) = image::open(&path) {
                                    let rgba = img.to_rgba8();
                                    let (w, h) = rgba.dimensions();
                                    let mut bgra = rgba.into_raw();
                                    for px in bgra.chunks_exact_mut(4) {
                                        px.swap(0, 2);
                                    }
                                    if let Some(buf) = image::RgbaImage::from_raw(w, h, bgra) {
                                        s.preview = Some(std::sync::Arc::new(RenderImage::new(
                                            smallvec::SmallVec::from_vec(vec![image::Frame::new(
                                                buf,
                                            )]),
                                        )));
                                        s.preview_version = state.preview_version;
                                    }
                                }
                            }
                            let frame_entity = s.frame_view.clone();
                            let hud_entity = s.hud_view.clone();
                            drop(s);
                            if let Some(view) = frame_entity {
                                view.update(cx, |_, cx| cx.notify());
                            }
                            if let Some(view) = hud_entity {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToScroll::HideHud { seq } => {
                            let s = st.borrow();
                            #[cfg(target_os = "macos")]
                            if let Some(ptr) = s.hud_ptr {
                                order_window(ptr, false);
                            }
                            s.send(&ScrollToMain::HudHidden { seq });
                        }
                        MainToScroll::ShowHud => {
                            let s = st.borrow();
                            #[cfg(target_os = "macos")]
                            if let Some(ptr) = s.hud_ptr {
                                order_window(ptr, true);
                            }
                            if let Some(view) = s.hud_view.clone() {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToScroll::Shutdown => cx.quit(),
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
