use crate::snipaste;
use overlay_proto::{read_msg, write_msg, MainToPin, PinToMain};
use std::collections::HashMap;
use std::io::BufReader;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use once_cell::sync::Lazy;

struct PinProc {
    child: Child,
    stdin: ChildStdin,
}

static PINS: Lazy<Mutex<HashMap<String, PinProc>>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// 贴图窗口走 GPUI 渲染器（独立进程，关闭即退出）；MOMENTOCR_OVERLAY=webview 回退旧 WebView。
pub fn enabled() -> bool {
    // 贴图窗口 GPUI 版先在 macOS 启用；Windows/Linux 真机验收前保留旧 WebView 贴图
    cfg!(target_os = "macos")
        && std::env::var("MOMENTOCR_OVERLAY")
        .map(|v| v != "webview")
        .unwrap_or(true)
        && crate::gpui_overlay::renderer_binary().is_ok()
}

pub fn spawn(
    label: &str,
    image_path: &str,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
) -> Result<(), String> {
    let binary = crate::gpui_overlay::renderer_binary()?;
    let temp_dir = snipaste::managed_temp_dir();
    let _ = std::fs::create_dir_all(&temp_dir);
    let mut child = Command::new(&binary)
        .arg("pin")
        .arg(label)
        .arg(image_path)
        .arg(x.to_string())
        .arg(y.to_string())
        .arg(width.max(40).to_string())
        .arg(height.max(40).to_string())
        .arg(temp_dir.to_string_lossy().to_string())
        .arg(scale.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("启动贴图渲染器失败 ({}): {e}", binary.display()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "贴图渲染器 stdin 不可用".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "贴图渲染器 stdout 不可用".to_string())?;

    PINS.lock()
        .map_err(|_| "贴图进程表锁损坏".to_string())?
        .insert(label.to_string(), PinProc { child, stdin });

    let label_owned = label.to_string();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_msg::<PinToMain>(&mut reader) {
                Ok(Some(msg)) => handle_msg(&label_owned, msg),
                _ => break,
            }
        }
        // 渲染器退出（用户关闭/崩溃/宿主收尾）：回收子进程与贴图状态
        let removed = PINS
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&label_owned));
        if let Some(mut proc) = removed {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
        snipaste::remove_pin(&label_owned);
    });
    Ok(())
}

fn handle_msg(label: &str, msg: PinToMain) {
    match msg {
        PinToMain::Copy { path } => match std::fs::read(&path) {
            Ok(bytes) => {
                if let Err(e) = crate::snipaste_copy_to_clipboard(bytes) {
                    eprintln!("[gpui-pin] 复制失败: {e}");
                }
            }
            Err(e) => eprintln!("[gpui-pin] 读取导出图失败: {e}"),
        },
        PinToMain::Save { path } => match std::fs::read(&path) {
            Ok(bytes) => {
                if let Err(e) = crate::snipaste_save_screenshot(bytes) {
                    eprintln!("[gpui-pin] 保存失败: {e}");
                }
            }
            Err(e) => eprintln!("[gpui-pin] 读取导出图失败: {e}"),
        },
        PinToMain::Position { x, y } => snipaste::update_pin_position(label, x, y),
        PinToMain::Closed { label: _ } => {
            snipaste::remove_pin(label);
        }
    }
}

/// 显示/隐藏贴图窗口；该 label 不是 GPUI 贴图时返回 false（交给旧 WebView 路径）
pub fn set_visible(label: &str, visible: bool) -> bool {
    let Ok(mut map) = PINS.lock() else {
        return false;
    };
    let Some(proc) = map.get_mut(label) else {
        return false;
    };
    write_msg(&mut proc.stdin, &MainToPin::SetVisible { visible }).is_ok()
}

pub fn close(label: &str) -> bool {
    let proc = PINS.lock().ok().and_then(|mut map| map.remove(label));
    let Some(mut proc) = proc else {
        return false;
    };
    let _ = write_msg(&mut proc.stdin, &MainToPin::Shutdown);
    drop(proc.stdin);
    std::thread::spawn(move || {
        for _ in 0..30 {
            match proc.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        let _ = proc.child.kill();
        let _ = proc.child.wait();
    });
    true
}

pub fn release_all_through() {
    let Ok(mut map) = PINS.lock() else {
        return;
    };
    for proc in map.values_mut() {
        let _ = write_msg(&mut proc.stdin, &MainToPin::ReleaseThrough);
    }
}

pub fn shutdown_all() {
    let drained: Vec<PinProc> = PINS
        .lock()
        .ok()
        .map(|mut map| map.drain().map(|(_, p)| p).collect())
        .unwrap_or_default();
    for mut proc in drained {
        let _ = write_msg(&mut proc.stdin, &MainToPin::Shutdown);
        drop(proc.stdin);
        let _ = proc.child.kill();
        let _ = proc.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_gpui_label_reports_fallback() {
        assert!(!set_visible("pin-does-not-exist", false));
        assert!(!close("pin-does-not-exist"));
    }
}
