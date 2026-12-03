//! 长截图（滚动拼接）会话管理：选区实况帧采集、Windows 自动滚动、
//! 透明穿透外框 `scroll-frame`、玻璃控制条 `scroll-hud` 与独立预览窗 `scroll-preview`。
//!
//! 生命周期：截图覆盖层工具栏点「长截图」→ `start_session`（收覆盖层、建外框与 HUD、
//! 启动采集循环）→ 用户手动/自动滚动 → `finish_session` → 编码无损 PNG 并打开预览窗；
//! `cancel_session` 或窗口被系统直接关闭时清理全部辅助窗并释放锁。

use anyhow::Result;
use base64::Engine;
use once_cell::sync::Lazy;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::scroll_stitch::{ScrollStitcher, StitchOutcome};
use crate::snipaste::{self, Frame, MonitorInfo};

pub const SCROLL_FRAME_LABEL: &str = "scroll-frame";
pub const SCROLL_HUD_LABEL: &str = "scroll-hud";
pub const SCROLL_PREVIEW_LABEL: &str = "scroll-preview";

/// 选区最小允许尺寸（物理像素）
pub const MIN_REGION_PX: u32 = 40;
/// 外框向选区四边外扩的物理像素（只在选区外环绘制，绝不入镜）
const FRAME_PAD: i32 = 3;
/// HUD 逻辑尺寸（控制条 + 实时缩略预览）
const HUD_LOGICAL_W: f64 = 240.0;
const HUD_LOGICAL_H: f64 = 376.0;
/// 自动滚动期间允许的光标微抖半径（超过即判定用户主动移鼠，立即暂停）
#[cfg(windows)]
const CURSOR_LEAVE_RADIUS: i32 = 16;
/// 自动滚动连续无变化判定触底的次数
const AUTO_BOTTOM_TICKS: u32 = 3;
/// 实时缩略图最小重编码间隔（毫秒）
const PREVIEW_THROTTLE_MS: u128 = 180;

/// 长截图运行状态
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollMode {
    Manual,
    Auto,
    Bottom,
    MaxHeight,
}

impl ScrollMode {
    fn as_str(self) -> &'static str {
        match self {
            ScrollMode::Manual => "manual",
            ScrollMode::Auto => "auto",
            ScrollMode::Bottom => "bottom",
            ScrollMode::MaxHeight => "max_height",
        }
    }
}

/// 推给前端（`scroll-frame` / `scroll-hud`）的轻量状态快照
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollStateSnapshot {
    pub active: bool,
    pub mode: String,
    pub auto_supported: bool,
    pub frames: u32,
    pub width: u32,
    pub height: u32,
    pub note: Option<String>,
    /// 外框四边相对选区的外扩物理像素 [top, right, bottom, left]
    pub border_insets: [u32; 4],
    pub scale: f64,
    /// 实时缩略图版本号（递增时 HUD 才拉取最新预览，避免无谓传输 base64）
    pub preview_version: u64,
}

struct ScrollSession {
    /// 全局物理坐标选区 (x, y, w, h)
    rect: (i32, i32, u32, u32),
    monitor: MonitorInfo,
    border_insets: [u32; 4],
    stitcher: ScrollStitcher,
    mode: ScrollMode,
    unchanged_streak: u32,
    no_overlap_streak: u32,
    wheel_step: i32,
    /// 自动滚动遇到 NoOverlap 时记录待回滚的向上增量（正值），下一拍先回滚再以减半步长重试
    pending_rollback: Option<i32>,
    #[cfg(windows)]
    cursor_anchor: (i32, i32),
    note: Option<String>,
    last_preview_at: Option<Instant>,
    preview_version: u64,
}

/// 最终拼接结果：预览窗加载、保存、复制、贴图、OCR 共享
struct ScrollResult {
    path: String,
    width: u32,
    height: u32,
    frames: u32,
    png_bytes: Vec<u8>,
    monitor: MonitorInfo,
}

/// 返回给预览窗的元数据与图像
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollPreviewData {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub base64: String,
}

static SESSION: Lazy<Mutex<Option<ScrollSession>>> = Lazy::new(|| Mutex::new(None));
static PREVIEW_JPEG: Lazy<Mutex<Option<String>>> = Lazy::new(|| Mutex::new(None));
static RESULT: Lazy<Mutex<Option<ScrollResult>>> = Lazy::new(|| Mutex::new(None));

static SCROLL_LOCK: AtomicBool = AtomicBool::new(false);
static LOOP_GEN: AtomicU64 = AtomicU64::new(0);
/// 辅助窗（scroll-frame/scroll-hud）当前处于「归属活跃会话」状态；
/// 程序主动销毁前先置 false，防止旧窗异步 Destroyed 事件误撤新会话或错放 SCROLL_LOCK。
static AUX_WINDOWS_LIVE: AtomicBool = AtomicBool::new(false);
/// 预览窗当前处于「归属最新 RESULT」状态；
/// 替换旧预览窗前先置 false，防止旧预览窗异步 Destroyed 事件把新写入的 RESULT 清空。
static PREVIEW_LIVE: AtomicBool = AtomicBool::new(false);

/// 当前是否存在活跃的长截图采集会话（供普通截图入口做互斥）
pub fn session_active() -> bool {
    SCROLL_LOCK.load(Ordering::SeqCst)
}

fn auto_supported() -> bool {
    cfg!(windows)
}

fn build_snapshot(session: &Option<ScrollSession>) -> ScrollStateSnapshot {
    match session {
        Some(s) => ScrollStateSnapshot {
            active: true,
            mode: s.mode.as_str().to_string(),
            auto_supported: auto_supported(),
            frames: s.stitcher.frame_count(),
            width: s.stitcher.width(),
            height: s.stitcher.height(),
            note: s.note.clone(),
            border_insets: s.border_insets,
            scale: s.monitor.scale,
            preview_version: s.preview_version,
        },
        None => ScrollStateSnapshot {
            active: false,
            mode: "manual".to_string(),
            auto_supported: auto_supported(),
            frames: 0,
            width: 0,
            height: 0,
            note: None,
            border_insets: [0; 4],
            scale: 1.0,
            preview_version: 0,
        },
    }
}

pub fn state_snapshot() -> ScrollStateSnapshot {
    let guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    build_snapshot(&guard)
}

pub fn preview_image() -> Option<String> {
    PREVIEW_JPEG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn refresh_preview(s: &mut ScrollSession, force: bool) {
    let elapsed_ok = s
        .last_preview_at
        .map(|t| t.elapsed().as_millis() >= PREVIEW_THROTTLE_MS)
        .unwrap_or(true);
    if !force && !elapsed_ok {
        return;
    }
    if let Ok(b64) = s.stitcher.encode_preview_jpeg(200, 1600) {
        *PREVIEW_JPEG.lock().unwrap_or_else(|e| e.into_inner()) = Some(b64);
        s.last_preview_at = Some(Instant::now());
        s.preview_version += 1;
    }
}

/// 校验选区落在单块显示器内并返回所属显示器与夹取后的矩形。
/// 对分数 DPI 屏幕（如 1366×768@150%）允许边缘 ±1px 舍入误差并夹入屏内，
/// 真正的跨屏选区仍严格拒绝。
pub fn rect_within_single_monitor(
    monitors: &[MonitorInfo],
    rect: (i32, i32, u32, u32),
) -> Option<(MonitorInfo, (i32, i32, u32, u32))> {
    let (rx, ry, rw, rh) = rect;
    if rw < MIN_REGION_PX || rh < MIN_REGION_PX {
        return None;
    }
    let rx2 = rx + rw as i32;
    let ry2 = ry + rh as i32;
    const EDGE_TOLERANCE: i32 = 1;
    for m in monitors {
        let mx2 = m.x + m.width as i32;
        let my2 = m.y + m.height as i32;
        if rx >= m.x - EDGE_TOLERANCE
            && ry >= m.y - EDGE_TOLERANCE
            && rx2 <= mx2 + EDGE_TOLERANCE
            && ry2 <= my2 + EDGE_TOLERANCE
        {
            let cx = rx.clamp(m.x, mx2);
            let cy = ry.clamp(m.y, my2);
            let cx2 = rx2.clamp(cx, mx2);
            let cy2 = ry2.clamp(cy, my2);
            let cw = (cx2 - cx) as u32;
            let ch = (cy2 - cy) as u32;
            if cw >= MIN_REGION_PX && ch >= MIN_REGION_PX {
                return Some((m.clone(), (cx, cy, cw, ch)));
            }
        }
    }
    None
}

/// 计算透明外框几何 `(fx, fy, fw, fh)` 以及四边相对选区的外扩像素 `[top, right, bottom, left]`。
/// 外扩夹在所属显示器范围内，贴边一侧外扩为 0（绝不向选区内侵占）。
fn compute_frame_bounds(
    monitor: &MonitorInfo,
    rect: (i32, i32, u32, u32),
) -> ((i32, i32, u32, u32), [u32; 4]) {
    let (rx, ry, rw, rh) = rect;
    let m_right = monitor.x + monitor.width as i32;
    let m_bottom = monitor.y + monitor.height as i32;

    let fx = (rx - FRAME_PAD).max(monitor.x);
    let fy = (ry - FRAME_PAD).max(monitor.y);
    let fr = (rx + rw as i32 + FRAME_PAD).min(m_right);
    let fb = (ry + rh as i32 + FRAME_PAD).min(m_bottom);

    let top = (ry - fy).max(0) as u32;
    let right = (fr - (rx + rw as i32)).max(0) as u32;
    let bottom = (fb - (ry + rh as i32)).max(0) as u32;
    let left = (rx - fx).max(0) as u32;

    let fw = (fr - fx).max(1) as u32;
    let fh = (fb - fy).max(1) as u32;
    ((fx, fy, fw, fh), [top, right, bottom, left])
}

/// 为 HUD 计算不与选区重叠的物理坐标；全屏等无法避让时退回显示器右下角
fn compute_hud_position(
    monitor: &MonitorInfo,
    rect: (i32, i32, u32, u32),
    hud_w: u32,
    hud_h: u32,
) -> (i32, i32) {
    let (rx, ry, rw, rh) = rect;
    let scale = if monitor.scale > 0.0 {
        monitor.scale
    } else {
        1.0
    };
    let gap = (12.0 * scale).round() as i32;
    let margin = (16.0 * scale).round() as i32;

    let min_x = monitor.x + margin;
    let min_y = monitor.y + margin;
    let max_x = (monitor.x + monitor.width as i32 - hud_w as i32 - margin).max(min_x);
    let max_y = (monitor.y + monitor.height as i32 - hud_h as i32 - margin).max(min_y);

    // 1) 选区右侧
    let right_x = rx + rw as i32 + gap;
    if right_x <= max_x {
        return (right_x, ry.clamp(min_y, max_y));
    }
    // 2) 选区左侧
    let left_x = rx - gap - hud_w as i32;
    if left_x >= min_x {
        return (left_x, ry.clamp(min_y, max_y));
    }
    // 3) 选区下方
    let below_y = ry + rh as i32 + gap;
    if below_y <= max_y {
        return ((rx + rw as i32 - hud_w as i32).clamp(min_x, max_x), below_y);
    }
    // 4) 选区上方
    let above_y = ry - gap - hud_h as i32;
    if above_y >= min_y {
        return ((rx + rw as i32 - hud_w as i32).clamp(min_x, max_x), above_y);
    }
    // 5) 兜底：显示器右下角（抓帧前会自动检测重叠并临时 cloak）
    (max_x, max_y)
}

/// 根据选区高度决定自动滚动的初始单步滚轮格数（负值向下，单位 WHEEL_DELTA = 120）
fn adaptive_wheel_step(region_height: u32) -> i32 {
    let notches = if region_height < 360 {
        2
    } else if region_height < 820 {
        3
    } else {
        4
    };
    -notches * 120
}

/// 从目标显示器整屏帧裁剪选区（先把全局物理坐标换算为显示器局部坐标）
fn crop_frame_local(
    full: &Frame,
    monitor: &MonitorInfo,
    rect: (i32, i32, u32, u32),
) -> Result<Frame> {
    let (rx, ry, rw, rh) = rect;
    let lx = rx - monitor.x;
    let ly = ry - monitor.y;
    if lx < 0
        || ly < 0
        || rw == 0
        || rh == 0
        || lx + rw as i32 > full.width as i32
        || ly + rh as i32 > full.height as i32
    {
        return Err(anyhow::anyhow!(
            "局部选区 ({lx},{ly} {rw}x{rh}) 超出显示器帧 {}x{}",
            full.width,
            full.height
        ));
    }
    let row_bytes = (full.width as usize) * 4;
    let crop_row_bytes = (rw as usize) * 4;
    let mut data = Vec::with_capacity(crop_row_bytes * rh as usize);
    for y in ly as usize..(ly as usize + rh as usize) {
        let start = y * row_bytes + (lx as usize) * 4;
        data.extend_from_slice(&full.data[start..start + crop_row_bytes]);
    }
    Frame::from_bgra(rw, rh, data).ok_or_else(|| anyhow::anyhow!("裁剪帧尺寸校验失败"))
}

fn capture_region(monitor: &MonitorInfo, rect: (i32, i32, u32, u32)) -> Result<Frame> {
    let full = snipaste::capture_monitor(monitor)?;
    crop_frame_local(&full, monitor, rect)
}

// ============ Windows 平台辅助（SendInput / 光标 / 无焦点 / Cloak） ============

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::{BOOL, HWND, POINT};
    use windows::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_CLOAK};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowLongPtrW, SetCursorPos, SetWindowLongPtrW, GWL_EXSTYLE,
        WS_EX_NOACTIVATE,
    };

    pub fn wheel_down(delta: i32) {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        // SAFETY: 传入有效定长数组切片与准确结构体大小
        unsafe {
            SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        }
    }

    pub fn cursor_pos() -> Option<(i32, i32)> {
        let mut pt = POINT::default();
        // SAFETY: pt 为栈上有效可写指针
        unsafe { GetCursorPos(&mut pt).ok()? };
        Some((pt.x, pt.y))
    }

    pub fn set_cursor(x: i32, y: i32) -> bool {
        // SAFETY: 标准 Win32 光标定位 API
        unsafe { SetCursorPos(x, y).is_ok() }
    }

    pub fn dwm_flush_twice() {
        // SAFETY: DwmFlush 无指针参数
        unsafe {
            let _ = DwmFlush();
            let _ = DwmFlush();
        }
    }

    /// 让窗口不参与前台激活（用于 scroll-frame，避免显示外框抢走底层滚动窗口焦点）
    pub fn set_window_no_activate(win: &tauri::WebviewWindow) {
        let Ok(hwnd) = win.hwnd() else { return };
        let hwnd = HWND(hwnd.0);
        // SAFETY: hwnd 来自存活的 Tauri 窗口，仅追加 WS_EX_NOACTIVATE 扩展样式
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 as isize));
        }
    }

    pub fn set_window_cloaked(win: &tauri::WebviewWindow, cloaked: bool) {
        let Ok(hwnd) = win.hwnd() else { return };
        let val = BOOL::from(cloaked);
        // SAFETY: hwnd 来自存活的 Tauri 窗口，val 大小与 DWMWA_CLOAK 要求一致
        unsafe {
            let _ = DwmSetWindowAttribute(
                HWND(hwnd.0),
                DWMWA_CLOAK,
                &val as *const BOOL as *const std::ffi::c_void,
                std::mem::size_of::<BOOL>() as u32,
            );
            let _ = DwmFlush();
        }
    }
}

/// 把自动滚动步长按整格 WHEEL_DELTA (120) 减半，最低保持 -120
fn halve_wheel_step(step: i32) -> i32 {
    let notches = (step.abs() / 120) / 2;
    -(notches.max(1)) * 120
}

#[cfg(not(windows))]
mod platform {
    pub fn set_window_no_activate(_win: &tauri::WebviewWindow) {}
}

/// 若 HUD 当前外框（含 4px 阴影边距）与选区相交，则抓帧前临时隐藏并在抓完恢复；
/// 不相交时零动作、零闪烁。
fn conceal_hud_if_overlapping(app: &tauri::AppHandle, rect: (i32, i32, u32, u32)) -> bool {
    let Some(win) = app.get_webview_window(SCROLL_HUD_LABEL) else {
        return false;
    };
    let (Ok(pos), Ok(size)) = (win.outer_position(), win.outer_size()) else {
        return false;
    };
    let (rx, ry, rw, rh) = rect;
    const SHADOW_PAD: i32 = 4;
    let intersects = (pos.x - SHADOW_PAD) < rx + rw as i32
        && (pos.x + size.width as i32 + SHADOW_PAD) > rx
        && (pos.y - SHADOW_PAD) < ry + rh as i32
        && (pos.y + size.height as i32 + SHADOW_PAD) > ry;
    if !intersects {
        return false;
    }
    #[cfg(windows)]
    {
        platform::set_window_cloaked(&win, true);
        platform::dwm_flush_twice();
    }
    #[cfg(not(windows))]
    {
        let _ = win.hide();
        std::thread::sleep(Duration::from_millis(35));
    }
    true
}

fn reveal_hud(app: &tauri::AppHandle) {
    let Some(win) = app.get_webview_window(SCROLL_HUD_LABEL) else {
        return;
    };
    #[cfg(windows)]
    platform::set_window_cloaked(&win, false);
    #[cfg(not(windows))]
    let _ = win.show();
}

/// 销毁指定标签的旧窗口并等待其完全移除（防止同 label 重建报 already exists）
async fn destroy_and_wait(app: &tauri::AppHandle, labels: &[&str]) {
    for label in labels {
        if let Some(w) = app.get_webview_window(label) {
            let _ = w.destroy();
        }
    }
    for _ in 0..80 {
        if labels.iter().all(|l| app.get_webview_window(l).is_none()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(12)).await;
    }
}

/// 从截图覆盖层激活长截图会话（async 命令：建窗不阻塞主线程）
pub async fn start_session(
    app: &tauri::AppHandle,
    rect: (i32, i32, u32, u32),
) -> Result<(), String> {
    if rect.2 < MIN_REGION_PX || rect.3 < MIN_REGION_PX {
        return Err(format!(
            "选区太小（需至少 {MIN_REGION_PX}×{MIN_REGION_PX} 像素）"
        ));
    }
    if SCROLL_LOCK
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("长截图会话已在进行中".to_string());
    }

    let result = start_session_inner(app, rect).await;
    if result.is_err() {
        SCROLL_LOCK.store(false, Ordering::SeqCst);
    }
    result
}

async fn start_session_inner(
    app: &tauri::AppHandle,
    rect: (i32, i32, u32, u32),
) -> Result<(), String> {
    let monitors = snipaste::enumerate_monitors(app).map_err(|e| e.to_string())?;
    let (monitor, rect) = rect_within_single_monitor(&monitors, rect)
        .ok_or_else(|| "长截图仅支持单显示器内的选区，请重新框选".to_string())?;

    // 清掉上次残留的辅助窗（此时 AUX_WINDOWS_LIVE 为 false，不会触发旧窗 Destroyed 回调误撤新会话）
    AUX_WINDOWS_LIVE.store(false, Ordering::SeqCst);
    destroy_and_wait(app, &[SCROLL_FRAME_LABEL, SCROLL_HUD_LABEL]).await;

    // 收起普通截图覆盖层（保留窗口复用），保持主窗口隐藏。
    // start_session 跑在工作线程，w.hide() 会排队到主线程：若不等隐藏落地就抓首帧，
    // Frame 0 会拍到暗色覆盖层遮罩，导致后续实时帧永远拼不上。
    // 因此 Windows 上先同步 cloak 全部覆盖层 → hide → 等 is_visible()==false → 解除 cloak → DwmFlush。
    let overlays = crate::overlay_windows(app);
    #[cfg(windows)]
    for w in &overlays {
        platform::set_window_cloaked(w, true);
    }
    crate::teardown_session_hidden(app);
    for _ in 0..40 {
        if overlays.iter().all(|w| !w.is_visible().unwrap_or(false)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    #[cfg(windows)]
    {
        for w in &overlays {
            platform::set_window_cloaked(w, false);
        }
        platform::dwm_flush_twice();
    }
    #[cfg(not(windows))]
    tokio::time::sleep(Duration::from_millis(60)).await;

    // 抓取首帧（放到阻塞线程池）
    let mon_first = monitor.clone();
    let first_frame =
        tauri::async_runtime::spawn_blocking(move || capture_region(&mon_first, rect))
            .await
            .map_err(|e| format!("抓屏任务异常：{e}"))?
            .map_err(|e| format!("抓取首帧失败：{e}"))?;

    let stitcher = ScrollStitcher::new(first_frame).map_err(|e| e.to_string())?;
    let (frame_bounds, border_insets) = compute_frame_bounds(&monitor, rect);

    let mut session = ScrollSession {
        rect,
        monitor: monitor.clone(),
        border_insets,
        stitcher,
        mode: ScrollMode::Manual,
        unchanged_streak: 0,
        no_overlap_streak: 0,
        wheel_step: adaptive_wheel_step(rect.3),
        pending_rollback: None,
        #[cfg(windows)]
        cursor_anchor: (0, 0),
        note: None,
        last_preview_at: None,
        preview_version: 0,
    };
    refresh_preview(&mut session, true);

    let gen = LOOP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(session);

    if let Err(e) = build_scroll_windows(app, &monitor, rect, frame_bounds) {
        cleanup_active_state(app);
        return Err(format!("创建长截图窗口失败：{e}"));
    }
    AUX_WINDOWS_LIVE.store(true, Ordering::SeqCst);

    let app_loop = app.clone();
    tauri::async_runtime::spawn(async move {
        capture_loop(app_loop, gen).await;
    });

    let _ = app.emit("scroll-capture-progress", state_snapshot());
    Ok(())
}

fn build_scroll_windows(
    app: &tauri::AppHandle,
    monitor: &MonitorInfo,
    rect: (i32, i32, u32, u32),
    frame_bounds: (i32, i32, u32, u32),
) -> tauri::Result<()> {
    let scale = if monitor.scale > 0.0 {
        monitor.scale
    } else {
        1.0
    };

    // 1) 透明鼠标穿透选区外框 scroll-frame（所有路由走 SPA 根 "/"，由 main.tsx 按 label 分发）
    let (fx, fy, fw, fh) = frame_bounds;
    let frame_win = WebviewWindowBuilder::new(app, SCROLL_FRAME_LABEL, WebviewUrl::App("/".into()))
        .title("长截图选区")
        .inner_size(fw as f64 / scale, fh as f64 / scale)
        .visible(false)
        .decorations(false)
        .transparent(true)
        .resizable(false)
        .maximizable(false)
        .always_on_top(true)
        .shadow(false)
        .skip_taskbar(true)
        .build()?;
    crate::place_window(&frame_win, fx, fy, fw, fh)?;
    frame_win.show()?;
    let _ = frame_win.set_ignore_cursor_events(true);
    let _ = frame_win.set_always_on_top(true);
    // 必须在 set_ignore_cursor_events 之后再加 WS_EX_NOACTIVATE，否则 tao 重写 GWL_EXSTYLE 会冲掉它
    platform::set_window_no_activate(&frame_win);

    // 2) 玻璃控制条 + 实时缩略预览窗 scroll-hud
    let hud_w = (HUD_LOGICAL_W * scale).round() as u32;
    let hud_h = (HUD_LOGICAL_H * scale).round() as u32;
    let (hx, hy) = compute_hud_position(monitor, rect, hud_w, hud_h);
    let hud_win = WebviewWindowBuilder::new(app, SCROLL_HUD_LABEL, WebviewUrl::App("/".into()))
        .title("长截图控制条")
        .inner_size(HUD_LOGICAL_W, HUD_LOGICAL_H)
        .visible(false)
        .decorations(false)
        .transparent(true)
        .resizable(false)
        .maximizable(false)
        .always_on_top(true)
        .shadow(true)
        .skip_taskbar(true)
        .build()?;
    crate::place_window(&hud_win, hx, hy, hud_w, hud_h)?;
    hud_win.show()?;
    let _ = hud_win.set_always_on_top(true);
    Ok(())
}

/// 切换自动滚动 / 暂停（async：开启前留 80ms 给按钮松手，避免移鼠误点）
pub async fn set_auto_scroll(app: &tauri::AppHandle, enabled: bool) -> Result<(), String> {
    if enabled && !auto_supported() {
        return Err("当前平台仅支持手动滚动".to_string());
    }

    if enabled {
        // 等 HUD 按钮 mouseup 完成，再把鼠标移到选区中心
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    let snap = {
        let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = guard.as_mut() else {
            return Err("长截图会话未激活".to_string());
        };
        if s.mode == ScrollMode::MaxHeight {
            return Err("已达最大拼接高度，请点击完成查看".to_string());
        }
        if enabled {
            #[cfg(windows)]
            {
                let (rx, ry, rw, rh) = s.rect;
                let cx = rx + rw as i32 / 2;
                let cy = ry + rh as i32 / 2;
                let moved = platform::set_cursor(cx, cy);
                s.cursor_anchor = platform::cursor_pos().unwrap_or((cx, cy));
                s.note = if moved {
                    None
                } else {
                    Some("无法移动光标，已按当前鼠标位置自动滚动".to_string())
                };
            }
            s.mode = ScrollMode::Auto;
            s.unchanged_streak = 0;
            s.no_overlap_streak = 0;
            s.pending_rollback = None;
            s.wheel_step = adaptive_wheel_step(s.rect.3);
        } else {
            s.mode = ScrollMode::Manual;
            s.pending_rollback = None;
            s.note = Some("已暂停自动滚动，可继续手动滚动".to_string());
        }
        build_snapshot(&guard)
    };

    let _ = app.emit("scroll-capture-progress", snap);
    Ok(())
}

/// 检查 Windows 自动滚动期间光标是否被用户主动移开（欧氏距离 > 16px）
#[cfg(windows)]
fn check_cursor_moved_away() -> bool {
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = guard.as_mut() else {
        return false;
    };
    if s.mode != ScrollMode::Auto {
        return false;
    }
    let Some((x, y)) = platform::cursor_pos() else {
        s.mode = ScrollMode::Manual;
        s.pending_rollback = None;
        s.note = Some("无法读取鼠标位置，已暂停自动滚动".to_string());
        return true;
    };
    let dx = (x - s.cursor_anchor.0) as i64;
    let dy = (y - s.cursor_anchor.1) as i64;
    let r = CURSOR_LEAVE_RADIUS as i64;
    if dx * dx + dy * dy > r * r {
        s.mode = ScrollMode::Manual;
        s.pending_rollback = None;
        s.note = Some("检测到鼠标移动，已暂停自动滚动".to_string());
        return true;
    }
    false
}

/// 自动滚动分段等待：每 70ms 检查一次会话代次、模式与移鼠，确保取消/暂停/移鼠即时生效
#[cfg(windows)]
async fn wait_auto_settle(app: &tauri::AppHandle, gen: u64, slices: usize) -> Option<bool> {
    for _ in 0..slices {
        tokio::time::sleep(Duration::from_millis(70)).await;
        if LOOP_GEN.load(Ordering::SeqCst) != gen {
            return None;
        }
        let still_auto = SESSION
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|s| s.mode == ScrollMode::Auto)
            .unwrap_or(false);
        if !still_auto {
            return Some(true);
        }
        if check_cursor_moved_away() {
            let _ = app.emit("scroll-capture-progress", state_snapshot());
            return Some(true);
        }
    }
    Some(false)
}

/// 后台采集主循环：手动模式 120ms 轮询；自动模式先发滚轮、分段等待（70ms 检移鼠）再抓帧拼接
async fn capture_loop(app: tauri::AppHandle, gen: u64) {
    loop {
        if LOOP_GEN.load(Ordering::SeqCst) != gen {
            return;
        }

        let (mode, rect, monitor, wheel_step, rollback_delta) = {
            let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
            let Some(s) = guard.as_mut() else { return };
            (
                s.mode,
                s.rect,
                s.monitor.clone(),
                s.wheel_step,
                s.pending_rollback.take(),
            )
        };

        if mode == ScrollMode::MaxHeight {
            tokio::time::sleep(Duration::from_millis(160)).await;
            continue;
        }

        if mode == ScrollMode::Auto {
            #[cfg(windows)]
            {
                if check_cursor_moved_away() {
                    let _ = app.emit("scroll-capture-progress", state_snapshot());
                    continue;
                }
                // 上一步跨度过大无重叠：先向上回滚到原位，等画面落稳再以减半步长重试向下滚动
                if let Some(up_delta) = rollback_delta {
                    platform::wheel_down(up_delta);
                    match wait_auto_settle(&app, gen, 3).await {
                        None => return,
                        Some(true) => continue,
                        Some(false) => {}
                    }
                }
                platform::wheel_down(wheel_step);
                // 分 4 段等待 280ms，确保用户移开鼠标或点取消/暂停时 70ms 内即响应
                match wait_auto_settle(&app, gen, 4).await {
                    None => return,
                    Some(true) => continue,
                    Some(false) => {}
                }
            }
            #[cfg(not(windows))]
            {
                let _ = (wheel_step, rollback_delta);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        } else {
            tokio::time::sleep(Duration::from_millis(120)).await;
            if LOOP_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
        }

        // 抓选区帧（HUD 与选区相交时临时隐身避让）
        let concealed = conceal_hud_if_overlapping(&app, rect);
        let mon_grab = monitor.clone();
        let grabbed =
            tauri::async_runtime::spawn_blocking(move || capture_region(&mon_grab, rect)).await;
        if concealed {
            reveal_hud(&app);
        }

        if LOOP_GEN.load(Ordering::SeqCst) != gen {
            return;
        }

        let frame = match grabbed {
            Ok(Ok(f)) => f,
            _ => continue,
        };

        // 推入拼接引擎，仅在状态/画布/提示发生变化时推送事件
        let maybe_snap = {
            let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
            let Some(s) = guard.as_mut() else { return };
            let prev_mode = s.mode;
            let prev_note = s.note.clone();
            let outcome = match s.stitcher.push_frame(frame) {
                Ok(o) => o,
                Err(_) => continue,
            };

            let mut changed = false;
            match outcome {
                StitchOutcome::Stitched { .. } => {
                    s.unchanged_streak = 0;
                    s.no_overlap_streak = 0;
                    s.note = None;
                    if s.mode == ScrollMode::Bottom {
                        s.mode = ScrollMode::Manual;
                    }
                    refresh_preview(s, s.stitcher.frame_count() <= 3);
                    changed = true;
                }
                StitchOutcome::Unchanged => {
                    if s.mode == ScrollMode::Auto {
                        s.unchanged_streak += 1;
                        if s.unchanged_streak >= AUTO_BOTTOM_TICKS {
                            s.mode = ScrollMode::Bottom;
                            s.note = Some("已滚动到底部，点击完成查看".to_string());
                            changed = true;
                        }
                    }
                }
                StitchOutcome::NoOverlap => {
                    s.unchanged_streak = 0;
                    s.no_overlap_streak += 1;
                    if s.mode == ScrollMode::Auto {
                        if s.wheel_step < -120 && s.no_overlap_streak == 1 {
                            // 先记下待向上回滚的幅度，再把步长按 120 整格减半重试
                            s.pending_rollback = Some(-s.wheel_step);
                            s.wheel_step = halve_wheel_step(s.wheel_step);
                            s.note = Some("滚动跨度较大，正在回滚并减小步长重试".to_string());
                        } else {
                            s.mode = ScrollMode::Manual;
                            s.pending_rollback = None;
                            s.note = Some("滚动跨度过大，请手动回滚一点衔接".to_string());
                        }
                        changed = true;
                    } else if s.no_overlap_streak >= 2 {
                        s.note = Some("滚动过快或反向滚动，请稍微回滚衔接".to_string());
                    }
                }
                StitchOutcome::MaxHeightReached { .. } => {
                    s.mode = ScrollMode::MaxHeight;
                    s.note = Some("已达最大拼接高度，请点击完成查看".to_string());
                    refresh_preview(s, true);
                    changed = true;
                }
            }

            if changed || s.mode != prev_mode || s.note != prev_note {
                Some(build_snapshot(&guard))
            } else {
                None
            }
        };

        if let Some(snap) = maybe_snap {
            let _ = app.emit("scroll-capture-progress", snap);
        }
    }
}

/// 完成采集：停循环 → 销毁外框与 HUD → 编码无损 PNG → 弹出独立长图预览窗
pub async fn finish_session(app: &tauri::AppHandle) -> Result<String, String> {
    LOOP_GEN.fetch_add(1, Ordering::SeqCst);
    AUX_WINDOWS_LIVE.store(false, Ordering::SeqCst);

    let extracted = {
        let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    *PREVIEW_JPEG.lock().unwrap_or_else(|e| e.into_inner()) = None;

    let Some(session) = extracted else {
        destroy_and_wait(app, &[SCROLL_FRAME_LABEL, SCROLL_HUD_LABEL]).await;
        SCROLL_LOCK.store(false, Ordering::SeqCst);
        return Err("长截图会话未激活".to_string());
    };

    // 先销毁外框和 HUD 并等其完全移除，再释放 SCROLL_LOCK，避免旧窗 Destroyed 竞态
    destroy_and_wait(app, &[SCROLL_FRAME_LABEL, SCROLL_HUD_LABEL]).await;
    SCROLL_LOCK.store(false, Ordering::SeqCst);

    let frames = session.stitcher.frame_count();
    let monitor = session.monitor;
    let frame = session.stitcher.to_frame();
    let width = frame.width;
    let height = frame.height;

    let (png_bytes, path_str) =
        tauri::async_runtime::spawn_blocking(move || -> Result<(Vec<u8>, String)> {
            let png = snipaste::encode_png(&frame)?;
            let path = snipaste::SnipasteManager::generate_temp_path("longshot");
            snipaste::SnipasteManager::save_to_file(&png, &path)?;
            Ok((png, path.to_string_lossy().to_string()))
        })
        .await
        .map_err(|e| format!("编码任务异常：{e}"))?
        .map_err(|e| format!("编码长截图失败：{e}"))?;

    // 必须在写入新 RESULT 前先关掉旧预览窗并置 PREVIEW_LIVE=false，
    // 否则旧预览窗异步 Destroyed 事件会清掉刚写入的新 RESULT。
    PREVIEW_LIVE.store(false, Ordering::SeqCst);
    destroy_and_wait(app, &[SCROLL_PREVIEW_LABEL]).await;

    *RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(ScrollResult {
        path: path_str.clone(),
        width,
        height,
        frames,
        png_bytes,
        monitor: monitor.clone(),
    });

    if let Err(e) = open_preview_window(app, &monitor, width, height) {
        clear_preview_cache();
        return Err(e);
    }
    PREVIEW_LIVE.store(true, Ordering::SeqCst);
    Ok(path_str)
}

fn cleanup_active_state(app: &tauri::AppHandle) {
    LOOP_GEN.fetch_add(1, Ordering::SeqCst);
    AUX_WINDOWS_LIVE.store(false, Ordering::SeqCst);
    SESSION.lock().unwrap_or_else(|e| e.into_inner()).take();
    *PREVIEW_JPEG.lock().unwrap_or_else(|e| e.into_inner()) = None;
    SCROLL_LOCK.store(false, Ordering::SeqCst);
    for label in [SCROLL_FRAME_LABEL, SCROLL_HUD_LABEL] {
        if let Some(w) = app.get_webview_window(label) {
            let _ = w.destroy();
        }
    }
}

/// 取消采集：停循环、销毁外框与 HUD、释放内存（应用保留托盘待命）
pub fn cancel_session(app: &tauri::AppHandle) {
    cleanup_active_state(app);
}

/// 辅助窗被外部方式（如 Alt+F4）销毁时的钩子：仅当该窗属于当前活跃会话时才联动取消
pub fn on_aux_window_destroyed(app: &tauri::AppHandle) {
    if AUX_WINDOWS_LIVE.swap(false, Ordering::SeqCst) {
        cleanup_active_state(app);
    }
}

/// 预览窗被外部方式销毁时的钩子：仅当属于当前活跃预览时才清结果缓存
pub fn on_preview_destroyed() {
    if PREVIEW_LIVE.swap(false, Ordering::SeqCst) {
        clear_preview_cache();
    }
}

/// 计算预览窗口逻辑尺寸、最小尺寸与物理落位；对小屏/高 DPI/竖屏保证 clamp 下界 <= 上界不 panic
fn compute_preview_window_rect(
    monitor: &MonitorInfo,
    img_w: u32,
    img_h: u32,
) -> (f64, f64, f64, f64, i32, i32, u32, u32) {
    let scale = if monitor.scale > 0.0 {
        monitor.scale
    } else {
        1.0
    };
    let mw_log = (monitor.width as f64 / scale).max(320.0);
    let mh_log = (monitor.height as f64 / scale).max(320.0);

    let max_w_log = (mw_log * 0.82).min((mw_log - 40.0).max(320.0)).max(320.0);
    let max_h_log = (mh_log * 0.86).min((mh_log - 40.0).max(320.0)).max(320.0);
    let floor_w = 540.0_f64.min(max_w_log);
    let floor_h = 480.0_f64.min(max_h_log);

    let want_w_log = (img_w as f64 / scale + 64.0).clamp(floor_w, max_w_log);
    let want_h_log = (img_h as f64 / scale + 112.0).clamp(floor_h, max_h_log);
    let min_w_log = 480.0_f64.min(want_w_log);
    let min_h_log = 380.0_f64.min(want_h_log);

    let pw = (want_w_log * scale).round() as u32;
    let ph = (want_h_log * scale).round() as u32;
    let px = monitor.x + ((monitor.width as i32 - pw as i32) / 2).max(0);
    let py = monitor.y + ((monitor.height as i32 - ph as i32) / 2).max(0);
    (want_w_log, want_h_log, min_w_log, min_h_log, px, py, pw, ph)
}

/// 创建并居中弹出独立预览窗口（调用前已清理旧预览窗）
fn open_preview_window(
    app: &tauri::AppHandle,
    monitor: &MonitorInfo,
    img_w: u32,
    img_h: u32,
) -> Result<(), String> {
    let (want_w_log, want_h_log, min_w_log, min_h_log, px, py, pw, ph) =
        compute_preview_window_rect(monitor, img_w, img_h);

    let win = WebviewWindowBuilder::new(app, SCROLL_PREVIEW_LABEL, WebviewUrl::App("/".into()))
        .title("长截图预览")
        .inner_size(want_w_log, want_h_log)
        .min_inner_size(min_w_log, min_h_log)
        .visible(false)
        .decorations(true)
        .resizable(true)
        .skip_taskbar(false)
        .build()
        .map_err(|e| format!("创建预览窗口失败：{e}"))?;

    crate::place_window(&win, px, py, pw, ph).map_err(|e| e.to_string())?;
    win.show().map_err(|e| e.to_string())?;
    let _ = win.set_focus();
    Ok(())
}

/// 预览窗拉取当前长图数据
pub fn preview_result_data() -> Result<ScrollPreviewData, String> {
    let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = guard.as_ref() else {
        return Err("没有可预览的长截图".to_string());
    };
    Ok(ScrollPreviewData {
        path: r.path.clone(),
        width: r.width,
        height: r.height,
        frames: r.frames,
        base64: base64::engine::general_purpose::STANDARD.encode(&r.png_bytes),
    })
}

/// 预览窗保存到桌面（默认文件名，不接收调用方路径）
pub fn save_result_to_desktop() -> Result<String, String> {
    let bytes = {
        let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = guard.as_ref() else {
            return Err("没有可保存的长截图".to_string());
        };
        r.png_bytes.clone()
    };
    let desktop = dirs::desktop_dir().ok_or("无法获取桌面路径")?;
    let path = desktop.join(format!(
        "longshot_{}.png",
        chrono::Local::now().format("%Y%m%d_%H%M%S")
    ));
    snipaste::SnipasteManager::save_to_file(&bytes, &path).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

/// 预览窗复制长图到剪贴板
pub fn copy_result_to_clipboard() -> Result<(), String> {
    let bytes = {
        let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = guard.as_ref() else {
            return Err("没有可复制的长截图".to_string());
        };
        r.png_bytes.clone()
    };
    let img = screenshots::image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    clipboard
        .set_image(arboard::ImageData {
            width: w as usize,
            height: h as usize,
            bytes: std::borrow::Cow::Owned(rgba.into_raw()),
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 预览窗创建贴图（长图若过高则初始窗口按显示器 82% 高度等比适配，保留无损原图）
pub async fn pin_result(app: &tauri::AppHandle) -> Result<(), String> {
    let (image_data, px, py, pw, ph) = {
        let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = guard.as_ref() else {
            return Err("没有可贴图的长截图".to_string());
        };
        let mon = &r.monitor;
        let max_h = mon.height as f64 * 0.82;
        let max_w = mon.width as f64 * 0.82;
        let zoom = (max_h / r.height as f64)
            .min(max_w / r.width as f64)
            .min(1.0);
        let pw = (r.width as f64 * zoom).round().max(40.0);
        let ph = (r.height as f64 * zoom).round().max(40.0);
        let px = mon.x as f64 + ((mon.width as f64 - pw) / 2.0).max(0.0);
        let py = mon.y as f64 + ((mon.height as f64 - ph) / 2.0).max(0.0);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&r.png_bytes);
        (b64, px, py, pw, ph)
    };

    crate::snipaste_create_pin(app.clone(), image_data, px, py, pw, ph).await?;
    close_preview_window(app);
    Ok(())
}

/// 预览窗送主窗口 OCR 识别，唤醒主窗口并关闭预览窗
pub fn ocr_result(app: &tauri::AppHandle) -> Result<(), String> {
    let path = {
        let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = guard.as_ref() else {
            return Err("没有可识别的长截图".to_string());
        };
        r.path.clone()
    };
    crate::restore_main_window(app);
    let _ = app.emit("snipaste-ocr", serde_json::json!({ "path": path }));
    close_preview_window(app);
    Ok(())
}

/// 清空预览结果缓存（供窗口 Destroyed 事件与关闭命令共用）
pub fn clear_preview_cache() {
    RESULT.lock().unwrap_or_else(|e| e.into_inner()).take();
}

pub fn close_preview_window(app: &tauri::AppHandle) {
    PREVIEW_LIVE.store(false, Ordering::SeqCst);
    clear_preview_cache();
    if let Some(w) = app.get_webview_window(SCROLL_PREVIEW_LABEL) {
        let _ = w.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor_primary() -> MonitorInfo {
        MonitorInfo {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
        }
    }

    fn monitor_secondary() -> MonitorInfo {
        MonitorInfo {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            scale: 1.5,
        }
    }

    #[test]
    fn validates_single_monitor_and_rejects_cross_monitor_or_tiny() {
        let mons = vec![monitor_primary(), monitor_secondary()];
        // 合法：完全落在副屏内
        let hit = rect_within_single_monitor(&mons, (2000, 100, 600, 500));
        assert_eq!(hit.map(|(m, _)| m.x), Some(1920));

        // 分数 DPI 1px 舍入误差：夹入屏内并放行
        let edge_hit = rect_within_single_monitor(&mons, (0, 0, 1921, 1080));
        assert_eq!(edge_hit.map(|(_, r)| r), Some((0, 0, 1920, 1080)));

        // 跨主副屏：必须拒绝
        assert!(rect_within_single_monitor(&mons, (1800, 100, 300, 400)).is_none());

        // 尺寸过小：必须拒绝
        assert!(rect_within_single_monitor(&mons, (100, 100, 30, 100)).is_none());
    }

    #[test]
    fn preview_window_rect_never_panics_on_small_or_portrait_monitors() {
        let cases = [
            // 1366x768 @ 150% -> 逻辑高 512（旧逻辑 clamp 会 panic）
            MonitorInfo {
                x: 0,
                y: 0,
                width: 1366,
                height: 768,
                scale: 1.5,
            },
            // 1280x720 @ 150% -> 逻辑高 480
            MonitorInfo {
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
                scale: 1.5,
            },
            // 竖屏 1080x1920 @ 200% -> 逻辑宽 540
            MonitorInfo {
                x: 0,
                y: 0,
                width: 1080,
                height: 1920,
                scale: 2.0,
            },
            // 常规 4K @ 150%
            MonitorInfo {
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
                scale: 1.5,
            },
        ];
        for m in cases {
            let (ww, wh, mw, mh, px, py, pw, ph) = compute_preview_window_rect(&m, 900, 4200);
            assert!(ww >= mw && wh >= mh);
            assert!(pw > 0 && ph > 0);
            assert!(px >= m.x && py >= m.y);
        }
    }

    #[test]
    fn halve_wheel_step_stays_negative_multiple_of_wheel_delta() {
        assert_eq!(halve_wheel_step(-480), -240);
        assert_eq!(halve_wheel_step(-360), -120);
        assert_eq!(halve_wheel_step(-240), -120);
        assert_eq!(halve_wheel_step(-120), -120);
    }

    #[test]
    fn frame_bounds_stay_strictly_outside_rect_and_clamp_at_monitor_edge() {
        let m = monitor_primary();
        // 居中选区：四边各外扩 3px
        let ((fx, fy, fw, fh), insets) = compute_frame_bounds(&m, (100, 200, 400, 300));
        assert_eq!((fx, fy, fw, fh), (97, 197, 406, 306));
        assert_eq!(insets, [3, 3, 3, 3]);

        // 贴左上角选区：上、左外扩归 0，绝不向内覆盖
        let ((fx2, fy2, fw2, fh2), insets2) = compute_frame_bounds(&m, (0, 0, 400, 300));
        assert_eq!((fx2, fy2, fw2, fh2), (0, 0, 403, 303));
        assert_eq!(insets2, [0, 3, 3, 0]);
    }

    #[test]
    fn hud_placement_avoids_selection_when_space_available() {
        let m = monitor_primary();
        let (hx, hy) = compute_hud_position(&m, (200, 100, 600, 500), 240, 376);
        // 选区右侧足够，应摆在右侧 200+600+12 = 812
        assert_eq!((hx, hy), (812, 100));

        // 靠右选区放不下右侧 → 自动改摆左侧
        let (hx2, _) = compute_hud_position(&m, (1200, 100, 650, 500), 240, 376);
        assert_eq!(hx2, 1200 - 12 - 240);
    }

    #[test]
    fn crops_secondary_monitor_with_global_offset() {
        // 模拟一张小尺寸验证偏移换算逻辑（40x40 显示器原点 (1920, 100)）
        let small_m = MonitorInfo {
            x: 1920,
            y: 100,
            width: 40,
            height: 40,
            scale: 1.0,
        };
        let mut data = vec![0u8; 40 * 40 * 4];
        // 在局部 (10, 5) 写入特征像素
        let p = (5 * 40 + 10) * 4;
        data[p] = 11;
        data[p + 1] = 22;
        data[p + 2] = 33;
        data[p + 3] = 255;
        let full = Frame::from_bgra(40, 40, data).unwrap();
        let cropped = crop_frame_local(&full, &small_m, (1920 + 10, 100 + 5, 10, 10)).unwrap();
        assert_eq!(&cropped.data[..4], &[11, 22, 33, 255]);
    }
}
