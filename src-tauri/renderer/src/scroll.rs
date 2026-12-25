use gpui::{
    canvas, div, point, prelude::*, px, rgb, rgba, size, App, Bounds, Context, Corners,
    DispatchPhase, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Render, RenderImage, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions,
};
use gpui_platform::application;
use crate::native_window;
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
    frame_ptr: Option<native_window::NativeWindow>,
    hud_ptr: Option<native_window::NativeWindow>,
    // Windows 下手动拖动 HUD：(按下时光标屏坐标 x/y, 窗口原点 x/y)
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    hud_drag: Option<(i32, i32, i32, i32)>,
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

/// 缩略预览几何：内边距 6px，内容宽 208；内容超出时贴底显示最新接缝（尾部），未超出时顶部对齐。
fn preview_image_rect(img_w: f32, img_h: f32) -> (f32, f32, f32, f32) {
    let box_x = 10.0f32;
    let box_y = 56.0f32;
    let inner_x = box_x + 6.0;
    let inner_y = box_y + 6.0;
    let inner_w = 208.0f32;
    let inner_h = 210.0f32;
    let w = img_w.max(1.0);
    let h = img_h.max(1.0);
    let scale = inner_w / w;
    let scaled_h = h * scale;
    // 超出时负偏移，露出底部最新内容；未超出时 0，顶部对齐
    let offset_y = (inner_h - scaled_h).min(0.0);
    (inner_x, inner_y + offset_y, inner_w, scaled_h)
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
            #[cfg(target_os = "windows")]
            {
                // GPUI 0.3.0 的 Windows 后端没有实现 start_window_move，这里手动跟踪拖动
                let _ = &window;
                let drag = {
                    let st = shared.borrow();
                    st.hud_ptr.and_then(|ptr| {
                        native_window::cursor_pos().and_then(|(cx, cy)| {
                            native_window::window_origin(ptr).map(|(wx, wy)| (cx, cy, wx, wy))
                        })
                    })
                };
                if let Some(d) = drag {
                    shared.borrow_mut().hud_drag = Some(d);
                }
            }
            #[cfg(not(target_os = "windows"))]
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
        let is_auto = st.mode == "auto";
        let mode_rgb = if is_auto {
            rgb(0x34C759)
        } else {
            rgb(0x1C1C1E)
        };
        let mut root = div()
            .size_full()
            .relative()
            .bg(rgba(0xFCFCFDF0))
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
                        .font_weight(gpui::FontWeight::SEMIBOLD)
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
        // 状态行分隔线
        root = root.child(
            div()
                .absolute()
                .left(px(10.0))
                .top(px(27.0))
                .w(px(220.0))
                .h(px(1.0))
                .bg(rgba(0x0000000F)),
        );
        // 预览占位
        if st.preview.is_none() {
            let placeholder = st
                .local_error
                .clone()
                .unwrap_or_else(|| "正在生成预览…".to_string());
            root = root.child(
                div()
                    .absolute()
                    .left(px(16.0))
                    .top(px(62.0))
                    .w(px(208.0))
                    .h(px(210.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(rgb(0x8E8E93))
                    .child(placeholder),
            );
        }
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
        // 按钮行（旧版图标按钮）
        for (x, y, w, h, btn, _label) in hud_buttons() {
            if btn == HudBtn::Auto && !st.auto_supported {
                continue;
            }
            let icon = match btn {
                HudBtn::Save => "save",
                HudBtn::Copy => "copy",
                HudBtn::Pin => "pin",
                HudBtn::Ocr => "scan_text",
                HudBtn::Auto => {
                    if is_auto {
                        "pause"
                    } else {
                        "play"
                    }
                }
            };
            let fg = if btn == HudBtn::Auto && is_auto {
                rgb(0x34C759)
            } else {
                rgb(0x3A3A3C)
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::icons::icon(icon, 16.0, fg)),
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
    let shared_move = shared.clone();
    window.on_mouse_event(move |_event: &MouseMoveEvent, phase, _window, _cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        #[cfg(target_os = "windows")]
        {
            let mut st = shared_move.borrow_mut();
            if let Some((cx0, cy0, wx0, wy0)) = st.hud_drag {
                if let (Some((cur_x, cur_y)), Some(ptr)) =
                    (native_window::cursor_pos(), st.hud_ptr)
                {
                    let nx = wx0 + (cur_x - cx0);
                    let ny = wy0 + (cur_y - cy0);
                    drop(st);
                    native_window::move_window_to(ptr, nx, ny);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = shared_move;
    });
    let shared_up = shared.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, _cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        #[cfg(target_os = "windows")]
        {
            shared_up.borrow_mut().hud_drag = None;
        }
        #[cfg(not(target_os = "windows"))]
        let _ = shared_up;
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
        let (ix, iy, iw, ih) = preview_image_rect(img_w, img_h);
        let image_bounds = Bounds {
            origin: point(o.x + px(ix), o.y + px(iy)),
            size: size(px(iw), px(ih)),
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
        frame_ptr: None,
        hud_ptr: None,
        hud_drag: None,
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
            #[cfg(target_os = "macos")]
            let frame_kind = WindowKind::Normal;
            #[cfg(not(target_os = "macos"))]
            let frame_kind = WindowKind::PopUp;
            let frame_opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(logical(fx)), px(logical(fy))),
                    size: size(px(logical(fw)), px(logical(fh))),
                })),
                titlebar: None,
                focus: false,
                show: true,
                kind: frame_kind,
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
                    if let Some(ptr) = native_window::from_window(window) {
                        frame_shared.borrow_mut().frame_ptr = Some(ptr);
                        native_window::configure_overlay_frame(ptr);
                        native_window::set_client_frame(
                            ptr,
                            fx.round() as i32,
                            fy.round() as i32,
                            fw.round().max(1.0) as u32,
                            fh.round().max(1.0) as u32,
                        );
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
                    if let Some(ptr) = native_window::from_window(window) {
                        hud_shared.borrow_mut().hud_ptr = Some(ptr);
                        native_window::configure_overlay_hud(ptr);
                        native_window::set_client_frame(
                            ptr,
                            hx.round() as i32,
                            hy.round() as i32,
                            hw.round().max(1.0) as u32,
                            hh.round().max(1.0) as u32,
                        );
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
                            // 仅当版本前进时解码新缩略图；重复/过期版本不覆盖
                            if state.preview_version > s.preview_version {
                                if let Some(path) = preview_path {
                                    match image::open(&path) {
                                        Ok(img) => {
                                            let rgba = img.to_rgba8();
                                            let (w, h) = rgba.dimensions();
                                            let mut bgra = rgba.into_raw();
                                            for p in bgra.chunks_exact_mut(4) {
                                                p.swap(0, 2);
                                            }
                                            if let Some(buf) = image::RgbaImage::from_raw(w, h, bgra) {
                                                s.preview = Some(std::sync::Arc::new(RenderImage::new(
                                                    smallvec::SmallVec::from_vec(vec![
                                                        image::Frame::new(buf),
                                                    ]),
                                                )));
                                                s.preview_version = state.preview_version;
                                            } else {
                                                s.local_error = Some("预览生成失败".to_string());
                                            }
                                        }
                                        Err(_) => {
                                            s.local_error = Some("预览生成失败".to_string());
                                        }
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
                            let mut s = st.borrow_mut();
                            if !s.hidden {
                                if let Some(ptr) = s.hud_ptr {
                                    native_window::set_overlay_visible(ptr, false);
                                }
                                s.hidden = true;
                            }
                            s.send(&ScrollToMain::HudHidden { seq });
                        }
                        MainToScroll::ShowHud => {
                            let mut s = st.borrow_mut();
                            if s.hidden {
                                if let Some(ptr) = s.hud_ptr {
                                    native_window::set_overlay_visible(ptr, true);
                                }
                                s.hidden = false;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_anchors_tail_when_taller_and_top_when_shorter() {
        // 短图：内容小于 210 高，顶部对齐在预览盒内边距内
        let (x, y, w, h) = preview_image_rect(200.0, 200.0);
        assert_eq!(x, 16.0);
        assert!((w - 208.0).abs() < 0.01);
        assert!((h - 208.0).abs() < 0.01);
        assert!((y - 62.0).abs() < 0.01);
        // 长图：超出预览盒，底部对齐露出最新接缝
        let (_, y2, _, h2) = preview_image_rect(200.0, 1000.0);
        assert!(h2 > 210.0);
        assert!((y2 + h2 - 272.0).abs() < 0.01);
    }

    #[test]
    fn mode_colors_match_legacy() {
        assert_eq!(mode_color("auto"), [0x34, 0xC7, 0x59]);
        assert_eq!(mode_color("bottom"), [0xFF, 0x95, 0x00]);
        assert_eq!(mode_color("max_height"), [0xFF, 0x95, 0x00]);
        assert_eq!(mode_color("manual"), [0x00, 0x7A, 0xFF]);
    }
}
