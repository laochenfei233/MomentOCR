use crate::{finish_instant_ocr, teardown_session, timing_log, SnipasteMode};
use once_cell::sync::Lazy;
use overlay_proto::{
    read_msg, write_msg, Action, FrameShm, MainToRenderer, Mode, MonitorFrame, RendererToMain,
    SessionId,
};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const READY_TIMEOUT: Duration = Duration::from_millis(1500);

struct Host {
    generation: u64,
    child: Child,
    stdin: ChildStdin,
    session_id: Option<SessionId>,
    frames: Vec<FrameShm>,
    ready: bool,
    started_at: Option<Instant>,
}

static HOST: Lazy<Mutex<Option<Host>>> = Lazy::new(|| Mutex::new(None));
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// instant 模式默认走 GPUI 覆盖层；设置 MOMENTOCR_OVERLAY=webview 可回退旧实现。
/// toolbar 模式在 M2 之前仍由旧 WebView 覆盖层承载。
pub fn enabled_for(mode: SnipasteMode) -> bool {
    mode_supported(mode)
        && std::env::var("MOMENTOCR_OVERLAY")
            .map(|v| v != "webview")
            .unwrap_or(true)
        && renderer_binary().is_ok()
}

fn mode_supported(mode: SnipasteMode) -> bool {
    mode == SnipasteMode::Instant
}

fn renderer_binary() -> Result<PathBuf, String> {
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
    let mut child = Command::new(&binary)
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
        ready: false,
        started_at: None,
    });
    Ok(())
}

fn clear_host_session(host: &mut Host) {
    host.session_id = None;
    host.ready = false;
    host.frames.clear();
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
            let _ = app.emit("snipaste-error", "截图渲染器意外退出，请重试".to_string());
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
        RendererToMain::Action { session_id, action } => {
            let (valid, started_at) = {
                let Ok(mut guard) = HOST.lock() else {
                    return;
                };
                let Some(host) = guard.as_mut() else {
                    return;
                };
                if host.generation != generation || host.session_id != Some(session_id) {
                    (false, None)
                } else {
                    let started_at = host.started_at;
                    clear_host_session(host);
                    (true, started_at)
                }
            };
            if !valid {
                return;
            }
            if let Some(t0) = started_at {
                let label = match &action {
                    Action::Ocr(rect) => format!(
                        "gpui overlay action ocr {}x{}",
                        rect.width.round() as i32,
                        rect.height.round() as i32
                    ),
                    Action::Cancel => "gpui overlay action cancel".to_string(),
                };
                timing_log(t0, &label);
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                match action {
                    Action::Ocr(rect) => {
                        if let Err(err) =
                            finish_instant_ocr(&app, (rect.x, rect.y, rect.width, rect.height))
                        {
                            teardown_session(&app);
                            let _ = app.emit("snipaste-error", format!("截图识别失败: {err}"));
                        }
                    }
                    Action::Cancel => {
                        crate::cancel_session(&app);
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
                let _ = app.emit("snipaste-error", message);
            });
        }
    }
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
    fn enabled_only_for_instant_and_can_fallback() {
        assert!(mode_supported(SnipasteMode::Instant));
        assert!(!mode_supported(SnipasteMode::Toolbar));
    }
}
