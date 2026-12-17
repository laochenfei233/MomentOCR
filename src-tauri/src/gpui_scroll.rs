use crate::scroll_capture::{self, ScrollStateSnapshot};
use crate::snipaste;
use base64::Engine;
use once_cell::sync::Lazy;
use overlay_proto::{read_msg, write_msg, MainToScroll, ScrollState, ScrollToMain};
use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

struct Host {
    generation: u64,
    child: Child,
    stdin: ChildStdin,
    hud_bounds: Option<(i32, i32, u32, u32)>,
    last_preview_version: u64,
}

static HOST: Lazy<Mutex<Option<Host>>> = Lazy::new(|| Mutex::new(None));
static ACKS: Lazy<Mutex<HashMap<u64, Sender<()>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);
static NEXT_HIDE_SEQ: AtomicU64 = AtomicU64::new(1);

/// 长截图辅助窗默认走 GPUI（macOS 先启用；其他平台保留 WebView 路径）。
pub fn enabled() -> bool {
    cfg!(target_os = "macos")
        && std::env::var("MOMENTOCR_OVERLAY")
            .map(|v| v != "webview")
            .unwrap_or(true)
        && crate::gpui_overlay::renderer_binary().is_ok()
}

pub fn active() -> bool {
    HOST.lock().map(|g| g.is_some()).unwrap_or(false)
}

pub fn spawn(
    app: &AppHandle,
    monitor: &snipaste::MonitorInfo,
    rect: (i32, i32, u32, u32),
    frame_bounds: (i32, i32, u32, u32),
    insets: [u32; 4],
) -> Result<(), String> {
    let binary = crate::gpui_overlay::renderer_binary()?;
    let scale = if monitor.scale > 0.0 { monitor.scale } else { 1.0 };
    let hud_w = (240.0 * scale).round().max(40.0) as u32;
    let hud_h = (340.0 * scale).round().max(40.0) as u32;
    let (hx, hy) = scroll_capture::compute_hud_position(monitor, rect, hud_w, hud_h);
    let (fx, fy, fw, fh) = frame_bounds;
    let mut child = Command::new(&binary)
        .arg("scroll")
        .arg(fx.to_string())
        .arg(fy.to_string())
        .arg(fw.to_string())
        .arg(fh.to_string())
        .arg(insets[0].to_string())
        .arg(insets[1].to_string())
        .arg(insets[2].to_string())
        .arg(insets[3].to_string())
        .arg(hx.to_string())
        .arg(hy.to_string())
        .arg(hud_w.to_string())
        .arg(hud_h.to_string())
        .arg(scale.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("启动长截图渲染器失败 ({}): {e}", binary.display()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "长截图渲染器 stdin 不可用".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "长截图渲染器 stdout 不可用".to_string())?;
    let generation = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
    *HOST.lock().map_err(|_| "长截图进程表锁损坏".to_string())? = Some(Host {
        generation,
        child,
        stdin,
        hud_bounds: Some((hx, hy, hud_w, hud_h)),
        last_preview_version: 0,
    });
    let app_clone = app.clone();
    std::thread::spawn(move || reader_loop(app_clone, generation, stdout));
    Ok(())
}

fn reader_loop(app: AppHandle, generation: u64, stdout: std::process::ChildStdout) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_msg::<ScrollToMain>(&mut reader) {
            Ok(Some(msg)) => handle_msg(&app, generation, msg),
            _ => break,
        }
    }
    // 渲染器退出：仅当仍是当前会话时回收并取消长截图
    let still_current = HOST
        .lock()
        .ok()
        .map(|mut guard| {
            if guard.as_ref().map(|h| h.generation) == Some(generation) {
                if let Some(mut host) = guard.take() {
                    let _ = host.child.kill();
                    let _ = host.child.wait();
                }
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if still_current && scroll_capture::session_active() {
        scroll_capture::cancel_session(&app);
    }
}

fn handle_msg(app: &AppHandle, generation: u64, msg: ScrollToMain) {
    match msg {
        ScrollToMain::Ready => {}
        ScrollToMain::HudBounds {
            x,
            y,
            width,
            height,
        } => {
            if let Ok(mut guard) = HOST.lock() {
                if let Some(host) = guard.as_mut() {
                    if host.generation == generation {
                        host.hud_bounds = Some((x, y, width, height));
                    }
                }
            }
        }
        ScrollToMain::HudHidden { seq } => {
            if let Ok(mut acks) = ACKS.lock() {
                if let Some(tx) = acks.remove(&seq) {
                    let _ = tx.send(());
                }
            }
        }
        ScrollToMain::ToggleAuto { enabled } => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = scroll_capture::set_auto_scroll(&app, enabled).await {
                    eprintln!("[gpui-scroll] 切换自动滚动失败: {e}");
                }
            });
        }
        ScrollToMain::Finish { action } => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let result = match action.as_str() {
                    "save" => scroll_capture::finish_save(&app).await.map(|_| ()),
                    "copy" => scroll_capture::finish_copy(&app).await,
                    "pin" => scroll_capture::finish_pin(&app).await,
                    "ocr" => scroll_capture::finish_ocr(&app).await,
                    other => Err(format!("未知的长截图动作: {other}")),
                };
                if let Err(e) = result {
                    eprintln!("[gpui-scroll] 完成动作失败: {e}");
                }
            });
        }
        ScrollToMain::Cancel => {
            scroll_capture::cancel_session(app);
        }
    }
}

/// 广播状态：照旧发 Tauri 事件，同时推送给 GPUI 辅助窗；预览版本变化时落一个缩略图文件供渲染器读取
pub fn progress(app: &AppHandle, snap: &ScrollStateSnapshot) {
    let _ = app.emit("scroll-capture-progress", snap);
    let state = ScrollState {
        active: snap.active,
        mode: snap.mode.clone(),
        auto_supported: snap.auto_supported,
        frames: snap.frames,
        width: snap.width,
        height: snap.height,
        note: snap.note.clone(),
        border_insets: snap.border_insets,
        scale: snap.scale,
        preview_version: snap.preview_version,
    };
    let Ok(mut guard) = HOST.lock() else {
        return;
    };
    let Some(host) = guard.as_mut() else {
        return;
    };
    let mut preview_path = None;
    if snap.preview_version > host.last_preview_version {
        if let Some(b64) = scroll_capture::preview_image() {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
                let dir = snipaste::managed_temp_dir();
                let _ = std::fs::create_dir_all(&dir);
                let path = dir.join(format!("longshot-preview-{}.jpg", snap.preview_version));
                if std::fs::write(&path, bytes).is_ok() {
                    preview_path = Some(path.to_string_lossy().to_string());
                    host.last_preview_version = snap.preview_version;
                }
            }
        }
    }
    let _ = write_msg(
        &mut host.stdin,
        &MainToScroll::State {
            state,
            preview_path,
        },
    );
}

fn hud_intersects(rect: (i32, i32, u32, u32)) -> Option<bool> {
    let guard = HOST.lock().ok()?;
    let host = guard.as_ref()?;
    let (hx, hy, hw, hh) = host.hud_bounds?;
    let (rx, ry, rw, rh) = rect;
    const SHADOW_PAD: i32 = 4;
    Some(
        (hx - SHADOW_PAD) < rx + rw as i32
            && (hx + hw as i32 + SHADOW_PAD) > rx
            && (hy - SHADOW_PAD) < ry + rh as i32
            && (hy + hh as i32 + SHADOW_PAD) > ry,
    )
}

/// 抓帧前如 HUD 与选区相交则请渲染器隐藏 HUD 并等待确认。
/// 返回 Ok(true) 已确认隐藏、Ok(false) 无需隐藏、Err(()) 隐藏未确认（应跳过本帧）。
pub fn hide_hud_for_capture(rect: (i32, i32, u32, u32)) -> Result<bool, ()> {
    match hud_intersects(rect) {
        Some(true) => {}
        _ => return Ok(false),
    }
    let seq = NEXT_HIDE_SEQ.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    if let Ok(mut acks) = ACKS.lock() {
        acks.insert(seq, tx);
    }
    let sent = {
        let Ok(mut guard) = HOST.lock() else {
            if let Ok(mut acks) = ACKS.lock() {
                acks.remove(&seq);
            }
            return Err(());
        };
        let Some(host) = guard.as_mut() else {
            if let Ok(mut acks) = ACKS.lock() {
                acks.remove(&seq);
            }
            return Err(());
        };
        write_msg(&mut host.stdin, &MainToScroll::HideHud { seq }).is_ok()
    };
    if !sent {
        if let Ok(mut acks) = ACKS.lock() {
            acks.remove(&seq);
        }
        return Err(());
    }
    match rx.recv_timeout(Duration::from_millis(400)) {
        Ok(()) => {
            std::thread::sleep(Duration::from_millis(25));
            Ok(true)
        }
        Err(_) => {
            if let Ok(mut acks) = ACKS.lock() {
                acks.remove(&seq);
            }
            Err(())
        }
    }
}

pub fn show_hud() {
    let Ok(mut guard) = HOST.lock() else {
        return;
    };
    if let Some(host) = guard.as_mut() {
        let _ = write_msg(&mut host.stdin, &MainToScroll::ShowHud);
    }
}

pub fn shutdown() {
    let host = HOST.lock().ok().and_then(|mut guard| guard.take());
    let Some(mut host) = host else {
        return;
    };
    let _ = write_msg(&mut host.stdin, &MainToScroll::Shutdown);
    let _ = host.stdin.flush();
    drop(host.stdin);
    for _ in 0..30 {
        if let Ok(Some(_)) = host.child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = host.child.kill();
    let _ = host.child.wait();
}
