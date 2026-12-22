use crate::{teardown_session, timing_log, SnipasteMode};
use once_cell::sync::Lazy;
use base64::Engine;
use overlay_proto::{
    read_msg, write_msg, Action, FrameShm, MainToRenderer, Mode, MonitorFrame, Rect,
    RendererToMain, SessionId, SharedImage,
};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const READY_TIMEOUT: Duration = Duration::from_millis(1500);

/// 宿主是 Windows GUI 子系统进程，直接拉起控制台子系统的 renderer 会弹出黑框窗口；
/// 统一用 CREATE_NO_WINDOW 启动渲染器（stdin/stdout 管道仍可用）。
pub(crate) fn renderer_command(binary: &std::path::Path) -> Command {
    let mut cmd = Command::new(binary);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

struct Host {
    generation: u64,
    child: Child,
    stdin: ChildStdin,
    session_id: Option<SessionId>,
    frames: Vec<FrameShm>,
    history_frames: Vec<FrameShm>,
    action_pending: bool,
    ready: bool,
    started_at: Option<Instant>,
}

static HOST: Lazy<Mutex<Option<Host>>> = Lazy::new(|| Mutex::new(None));
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// instant 与 toolbar 模式默认走 GPUI 覆盖层；设置 MOMENTOCR_OVERLAY=webview 可回退旧实现。
pub fn enabled_for(mode: SnipasteMode) -> bool {
    mode_supported(mode)
        && std::env::var("MOMENTOCR_OVERLAY")
            .map(|v| v != "webview")
            .unwrap_or(true)
        && renderer_binary().is_ok()
}

fn mode_supported(_mode: SnipasteMode) -> bool {
    true
}

pub(crate) fn renderer_binary() -> Result<PathBuf, String> {
    if let Ok(path) = std::env::var("MOMENTOCR_RENDERER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "MOMENTOCR_RENDERER 指向的文件不存在: {}",
            path.display()
        ));
    }
    let exe = std::env::current_exe().map_err(|e| format!("无法定位主程序路径: {e}"))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "无法定位主程序目录".to_string())?;
    let ext = if cfg!(windows) { ".exe" } else { "" };
    // 打包后在包内的 sidecar 名（externalBin），dev 下为 tauri-build 拷贝的产物
    let sidecar = format!("moment-overlay-renderer{ext}");
    // 兼容直接 cargo build --workspace 产生的开发态二进制
    let legacy = format!("moment-renderer{ext}");
    for name in [sidecar.as_str(), legacy.as_str()] {
        let candidates = [
            dir.join(name),
            dir.join("resources").join(name),
            dir.join("../Resources").join(name),
            dir.join("../Resources/bin").join(name),
        ];
        for candidate in candidates {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "找不到渲染器可执行文件 {sidecar}，请先执行 npm run prepare:renderer 或 cargo build --workspace"
    ))
}

fn ensure_host(app: &AppHandle) -> Result<(), String> {
    let mut guard = HOST.lock().map_err(|_| "渲染器状态锁损坏".to_string())?;
    if let Some(host) = guard.as_mut() {
        match host.child.try_wait() {
            Ok(None) => return Ok(()),
            _ => {
                *guard = None;
            }
        }
    }

    let binary = renderer_binary()?;
    let mut child = renderer_command(&binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("启动截图渲染器失败 ({}): {e}", binary.display()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "渲染器 stdin 不可用".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "渲染器 stdout 不可用".to_string())?;

    let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst);
    let app_reader = app.clone();
    std::thread::spawn(move || reader_loop(app_reader, stdout, generation));

    *guard = Some(Host {
        generation,
        child,
        stdin,
        session_id: None,
        frames: Vec::new(),
        history_frames: Vec::new(),
        action_pending: false,
        ready: false,
        started_at: None,
    });
    Ok(())
}

fn clear_host_session(host: &mut Host) {
    host.session_id = None;
    host.ready = false;
    host.frames.clear();
    host.history_frames.clear();
    host.action_pending = false;
    host.started_at = None;
}

fn reader_loop(app: AppHandle, stdout: std::process::ChildStdout, generation: u64) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_msg::<RendererToMain>(&mut reader) {
            Ok(Some(msg)) => handle_renderer_msg(&app, generation, msg),
            Ok(None) => {
                handle_renderer_exit(&app, generation, None);
                return;
            }
            Err(err) => {
                handle_renderer_exit(&app, generation, Some(format!("截图渲染通道异常: {err}")));
                return;
            }
        }
    }
}

fn handle_renderer_exit(app: &AppHandle, generation: u64, reason: Option<String>) {
    let had_session = {
        let Ok(mut guard) = HOST.lock() else {
            return;
        };
        let matches = guard
            .as_ref()
            .map(|h| h.generation == generation)
            .unwrap_or(false);
        if !matches {
            return;
        }
        let Some(mut host) = guard.take() else {
            return;
        };
        let had = host.session_id.take().is_some();
        // 子进程已退出或管道断开，回收避免僵尸进程；阻塞等待放进独立线程
        std::thread::spawn(move || {
            let _ = host.stdin.flush();
            for _ in 0..30 {
                match host.child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                    Err(_) => break,
                }
            }
            let _ = host.child.kill();
            let _ = host.child.wait();
        });
        had
    };
    if let Some(reason) = reason {
        eprintln!("[gpui-overlay] {reason}");
    }
    if had_session {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            teardown_session(&app);
            crate::emit_snipaste_error(&app, "截图渲染器意外退出，请重试".to_string());
        });
    }
}

fn handle_renderer_msg(app: &AppHandle, generation: u64, msg: RendererToMain) {
    match msg {
        RendererToMain::Ready { session_id } => {
            let mut ready_log = None;
            if let Ok(mut guard) = HOST.lock() {
                if let Some(host) = guard.as_mut() {
                    if host.generation == generation && host.session_id == Some(session_id) {
                        host.ready = true;
                        // 渲染器已完成纹理上传；释放共享内存映射
                        host.frames.clear();
                        ready_log = host.started_at;
                    }
                }
            }
            if let Some(t0) = ready_log {
                timing_log(t0, "gpui overlay ready");
            }
        }
        RendererToMain::Activity { session_id } => {
            let valid = HOST
                .lock()
                .ok()
                .and_then(|g| {
                    g.as_ref()
                        .map(|h| h.generation == generation && h.session_id == Some(session_id))
                })
                .unwrap_or(false);
            if valid {
                crate::snipaste::touch_activity();
            }
        }
        RendererToMain::History {
            session_id,
            request_id,
            delta,
        } => {
            let reply = {
                let Ok(mut guard) = HOST.lock() else {
                    return;
                };
                let Some(host) = guard.as_mut() else {
                    return;
                };
                if host.generation != generation || host.session_id != Some(session_id) {
                    return;
                }
                host.history_frames.clear();
                load_history_frame(delta)
            };
            let msg = match reply {
                Ok((frame, shm)) => {
                    if let Ok(mut guard) = HOST.lock() {
                        if let Some(host) = guard.as_mut() {
                            if host.generation == generation
                                && host.session_id == Some(session_id)
                            {
                                host.history_frames.push(shm);
                            }
                        }
                    }
                    MainToRenderer::HistoryFrame {
                        session_id,
                        request_id,
                        frame: Some(frame),
                    }
                }
                Err(_) => MainToRenderer::HistoryFrame {
                    session_id,
                    request_id,
                    frame: None,
                },
            };
            if let Ok(mut guard) = HOST.lock() {
                if let Some(host) = guard.as_mut() {
                    if host.generation == generation && host.session_id == Some(session_id) {
                        let _ = write_msg(&mut host.stdin, &msg);
                    }
                }
            }
        }
        RendererToMain::Action { session_id, action } => {
            let started_at = {
                let Ok(mut guard) = HOST.lock() else {
                    return;
                };
                let Some(host) = guard.as_mut() else {
                    return;
                };
                if host.generation != generation
                    || host.session_id != Some(session_id)
                    || host.action_pending
                {
                    return;
                }
                host.action_pending = true;
                host.started_at
            };
            if let Some(t0) = started_at {
                timing_log(t0, &action_label(&action));
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(message) = handle_action(&app, session_id, action).await {
                    let delivered = {
                        let Ok(mut guard) = HOST.lock() else {
                            return;
                        };
                        guard
                            .as_mut()
                            .filter(|h| h.generation == generation && h.session_id == Some(session_id))
                            .map(|host| {
                                host.action_pending = false;
                                write_msg(
                                    &mut host.stdin,
                                    &MainToRenderer::ActionFailed {
                                        session_id,
                                        message: message.clone(),
                                    },
                                )
                                .is_ok()
                            })
                            .unwrap_or(false)
                    };
                    if !delivered {
                        teardown_session(&app);
                        crate::emit_snipaste_error(&app, message);
                    }
                }
            });
        }
        RendererToMain::Error {
            session_id,
            message,
        } => {
            let matches = {
                let Ok(mut guard) = HOST.lock() else {
                    return;
                };
                let Some(host) = guard.as_mut() else {
                    return;
                };
                if host.generation != generation {
                    return;
                }
                match session_id {
                    Some(id) if host.session_id == Some(id) => {
                        clear_host_session(host);
                        true
                    }
                    None if host.session_id.is_some() => {
                        clear_host_session(host);
                        true
                    }
                    _ => false,
                }
            };
            if !matches {
                return;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                teardown_session(&app);
                crate::emit_snipaste_error(&app, message);
            });
        }
    }
}

fn action_label(action: &Action) -> String {
    match action {
        Action::Cancel => "gpui overlay action cancel".to_string(),
        Action::Ocr { rect, .. } => format!(
            "gpui overlay action ocr {}x{}",
            rect.width.round() as i32,
            rect.height.round() as i32
        ),
        Action::Copy { rect, .. } => format!(
            "gpui overlay action copy {}x{}",
            rect.width.round() as i32,
            rect.height.round() as i32
        ),
        Action::Save { rect, .. } => format!(
            "gpui overlay action save {}x{}",
            rect.width.round() as i32,
            rect.height.round() as i32
        ),
        Action::Pin { rect, .. } => format!(
            "gpui overlay action pin {}x{}",
            rect.width.round() as i32,
            rect.height.round() as i32
        ),
        Action::LongScreenshot { rect } => format!(
            "gpui overlay action long screenshot {}x{}",
            rect.width.round() as i32,
            rect.height.round() as i32
        ),
    }
}

/// 历史回放帧：按需解码最近截图环形缓冲中的一张，BGRA 载入共享内存
fn load_history_frame(delta: i32) -> Result<(MonitorFrame, FrameShm), String> {
    let path = crate::snipaste::history_step(delta as isize).ok_or("没有截图历史".to_string())?;
    let data = std::fs::read(&path).map_err(|e| format!("读取历史截图失败: {e}"))?;
    let img = screenshots::image::load_from_memory(&data)
        .map_err(|e| format!("解码历史截图失败: {e}"))?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err("历史截图尺寸非法".to_string());
    }
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let (shm, shm_id) = FrameShm::create(&bgra)?;
    Ok((
        MonitorFrame {
            index: 0,
            x: 0,
            y: 0,
            width,
            height,
            scale: 1.0,
            shm_id,
            byte_len: bgra.len(),
        },
        shm,
    ))
}

/// 打开并校验渲染器回传的合图，返回校验过的 BGRA 像素
fn composite_bytes(rect: &Rect, img: &SharedImage) -> Result<Vec<u8>, String> {
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || rect.width < 1.0
        || rect.height < 1.0
    {
        return Err("无效的选区尺寸".to_string());
    }
    let expect_w = rect.width.round() as u32;
    let expect_h = rect.height.round() as u32;
    if img.width == 0 || img.height == 0 || img.width > 16384 || img.height > 16384 {
        return Err("合图尺寸非法".to_string());
    }
    let expect_len = (img.width as usize)
        .checked_mul(img.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "合图尺寸溢出".to_string())?;
    if img.byte_len != expect_len {
        return Err(format!("合图长度不匹配: {} != {expect_len}", img.byte_len));
    }
    if expect_len > 256 * 1024 * 1024 {
        return Err("合图过大".to_string());
    }
    if img.width != expect_w || img.height != expect_h {
        return Err(format!(
            "合图尺寸与选区不一致: {}x{} != {expect_w}x{expect_h}",
            img.width, img.height
        ));
    }
    let shm = FrameShm::open(&img.shm_id, img.byte_len)?;
    Ok(shm.bytes().to_vec())
}

fn composite_png(rect: &Rect, img: &SharedImage) -> Result<Vec<u8>, String> {
    let bytes = composite_bytes(rect, img)?;
    let frame = crate::snipaste::Frame::from_bgra(img.width, img.height, bytes)
        .ok_or_else(|| "合图缓冲区尺寸不匹配".to_string())?;
    crate::snipaste::encode_png(&frame).map_err(|e| e.to_string())
}

async fn handle_action(app: &AppHandle, session_id: SessionId, action: Action) -> Result<(), String> {
    match action {
        Action::Cancel => {
            crate::cancel_session(app);
            Ok(())
        }
        Action::Ocr { rect, composite } => match composite {
            None => finish_live_ocr(app, rect),
            Some(img) => {
                let png = composite_png(&rect, &img)?;
                let path = crate::snipaste::SnipasteManager::generate_temp_path("crop");
                crate::snipaste::SnipasteManager::save_to_file(&png, &path)
                    .map_err(|e| e.to_string())?;
                teardown_session(app);
                crate::deliver_ocr_request(app, path.to_string_lossy().to_string());
                Ok(())
            }
        },
        Action::Copy { rect, composite } => {
            let png = composite_png(&rect, &composite)?;
            crate::snipaste_copy_to_clipboard(png)?;
            teardown_session(app);
            Ok(())
        }
        Action::Save { rect, composite } => {
            let png = composite_png(&rect, &composite)?;
            crate::snipaste_save_screenshot(png)?;
            teardown_session(app);
            Ok(())
        }
        Action::Pin { rect, composite } => {
            let png = composite_png(&rect, &composite)?;
            let image_data = base64::engine::general_purpose::STANDARD.encode(&png);
            crate::snipaste_create_pin(
                app.clone(),
                image_data,
                rect.x,
                rect.y,
                rect.width.max(40.0),
                rect.height.max(40.0),
            )
            .await?;
            crate::teardown_session_hidden(app);
            Ok(())
        }
        Action::LongScreenshot { rect } => {
            let x = rect.x.round() as i32;
            let y = rect.y.round() as i32;
            let width = rect.width.round().max(1.0) as u32;
            let height = rect.height.round().max(1.0) as u32;
            crate::scroll_capture::start_session(app, (x, y, width, height)).await?;
            let _ = session_id;
            Ok(())
        }
    }
}

fn finish_live_ocr(app: &AppHandle, rect: Rect) -> Result<(), String> {
    let png = crate::snipaste::crop_session_region((rect.x, rect.y, rect.width, rect.height))
        .map_err(|e: anyhow::Error| e.to_string())?;
    let path = crate::snipaste::SnipasteManager::generate_temp_path("crop");
    crate::snipaste::SnipasteManager::save_to_file(&png, &path)
        .map_err(|e: anyhow::Error| e.to_string())?;
    teardown_session(app);
    crate::deliver_ocr_request(app, path.to_string_lossy().to_string());
    Ok(())
}

pub fn start(
    app: &AppHandle,
    session_id: SessionId,
    mode: SnipasteMode,
    cursor_monitor: usize,
    monitors: &[crate::snipaste::MonitorInfo],
    frames: &[crate::snipaste::Frame],
    t0: Instant,
) -> Result<(), String> {
    if monitors.len() != frames.len() {
        return Err("显示器与冻结帧数量不一致".to_string());
    }
    let mut shms = Vec::with_capacity(frames.len());
    let mut descriptors = Vec::with_capacity(frames.len());
    for (index, (monitor, frame)) in monitors.iter().zip(frames.iter()).enumerate() {
        let (shm, shm_id) = FrameShm::create(&frame.data)?;
        descriptors.push(MonitorFrame {
            index,
            x: monitor.x,
            y: monitor.y,
            width: frame.width,
            height: frame.height,
            scale: monitor.scale,
            shm_id,
            byte_len: frame.data.len(),
        });
        shms.push(shm);
    }

    ensure_host(app)?;
    let mut guard = HOST.lock().map_err(|_| "渲染器状态锁损坏".to_string())?;
    let host = guard.as_mut().ok_or_else(|| "渲染器未启动".to_string())?;
    let proto_mode = match mode {
        SnipasteMode::Instant => Mode::Instant,
        SnipasteMode::Toolbar => Mode::Toolbar,
    };
    host.session_id = Some(session_id);
    host.action_pending = false;
    host.ready = false;
    host.started_at = Some(t0);
    host.frames = shms;
    write_msg(
        &mut host.stdin,
        &MainToRenderer::Prepare {
            session_id,
            mode: proto_mode,
            cursor_monitor,
            monitors: descriptors,
        },
    )
    .map_err(|e| {
        clear_host_session(host);
        format!("发送截图会话失败: {e}")
    })?;
    Ok(())
}

/// 原子判定“未就绪且仍是当前会话”，并清掉会话、通知渲染器收起。
/// 返回 true 表示调用方应执行取消与报错；Ready 已到或会话已换则返回 false。
pub fn timeout_if_pending(session_id: SessionId) -> bool {
    let Ok(mut guard) = HOST.lock() else {
        return false;
    };
    let Some(host) = guard.as_mut() else {
        return false;
    };
    if host.session_id != Some(session_id) || host.ready {
        return false;
    }
    let id = host.session_id.take();
    if let Some(id) = id {
        let _ = write_msg(&mut host.stdin, &MainToRenderer::Dismiss { session_id: id });
    }
    host.ready = false;
    host.frames.clear();
    host.started_at = None;
    let _ = host.stdin.flush();
    true
}

pub fn dismiss() {
    let Ok(mut guard) = HOST.lock() else {
        return;
    };
    let Some(host) = guard.as_mut() else {
        return;
    };
    if let Some(session_id) = host.session_id.take() {
        let _ = write_msg(&mut host.stdin, &MainToRenderer::Dismiss { session_id });
    }
    host.ready = false;
    host.frames.clear();
    host.started_at = None;
    let _ = host.stdin.flush();
}

pub fn shutdown() {
    let Ok(mut guard) = HOST.lock() else {
        return;
    };
    let Some(mut host) = guard.take() else {
        return;
    };
    let _ = write_msg(&mut host.stdin, &MainToRenderer::Shutdown);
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

pub fn ready_timeout() -> Duration {
    READY_TIMEOUT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_instant_and_toolbar_modes() {
        assert!(mode_supported(SnipasteMode::Instant));
        assert!(mode_supported(SnipasteMode::Toolbar));
    }

    #[test]
    fn composite_validation_rejects_bad_dimensions_and_lengths() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 4.0,
            height: 3.0,
        };
        let img = SharedImage {
            shm_id: "missing".to_string(),
            byte_len: 48,
            width: 4,
            height: 3,
        };
        assert!(composite_bytes(&rect, &img).is_err());
        let bad_len = SharedImage {
            shm_id: "missing".to_string(),
            byte_len: 47,
            width: 4,
            height: 3,
        };
        assert!(composite_bytes(&rect, &bad_len).unwrap_err().contains("长度"));
        let bad_dims = SharedImage {
            shm_id: "missing".to_string(),
            byte_len: 60,
            width: 5,
            height: 3,
        };
        assert!(composite_bytes(&rect, &bad_dims).unwrap_err().contains("不一致"));
        let overflow = SharedImage {
            shm_id: "missing".to_string(),
            byte_len: usize::MAX,
            width: u32::MAX,
            height: u32::MAX,
        };
        assert!(composite_bytes(&rect, &overflow).is_err());
    }
}
