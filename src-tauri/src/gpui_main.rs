use crate::main_state;
use overlay_proto::{
    read_msg, write_msg, AppToMain, ComponentStatusInfo, ComponentsStatus, Feedback, MainSettings,
    MainToApp,
};
use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::time::Duration;
use once_cell::sync::Lazy;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

struct Host {
    generation: u64,
    child: Child,
    stdin: ChildStdin,
}

static HOST: Lazy<Mutex<Option<Host>>> = Lazy::new(|| Mutex::new(None));
static ACKS: Lazy<Mutex<HashMap<u64, Sender<()>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static NEXT_HIDE_SEQ: Lazy<std::sync::atomic::AtomicU64> =
    Lazy::new(|| std::sync::atomic::AtomicU64::new(1));
static PENDING_UPDATE: Lazy<Mutex<Option<Update>>> = Lazy::new(|| Mutex::new(None));
static NEXT_GEN: Lazy<std::sync::atomic::AtomicU64> =
    Lazy::new(|| std::sync::atomic::AtomicU64::new(1));

/// 主窗口 GPUI 版全平台默认启用；设置 MOMENTOCR_MAIN=webview 可临时回退旧 WebView 主窗口。
pub fn enabled() -> bool {
    std::env::var("MOMENTOCR_MAIN")
        .map(|v| v != "webview")
        .unwrap_or(true)
        && std::env::var("MOMENTOCR_OVERLAY")
            .map(|v| v != "webview")
            .unwrap_or(true)
        && crate::gpui_overlay::renderer_binary().is_ok()
}

pub fn active() -> bool {
    HOST.lock().map(|g| g.is_some()).unwrap_or(false)
}

pub fn legacy_import_needed(app: &AppHandle) -> bool {
    enabled() && main_state::legacy_needed(app)
}

pub fn import_legacy_and_launch(app: &AppHandle, payload: &str) -> Result<(), String> {
    main_state::import_legacy(app, payload)?;
    if !active() {
        start(app)?;
    }
    // 先确保 GPUI 主窗口进程已拉起，再销毁旧 WebView，避免无窗口触发退出
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
        let _ = win.destroy();
    }
    Ok(())
}

pub fn start(app: &AppHandle) -> Result<(), String> {
    let binary = crate::gpui_overlay::renderer_binary()?;
    let mut child = crate::gpui_overlay::renderer_command(&binary)
        .arg("main")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("启动主窗口渲染器失败 ({}): {e}", binary.display()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "主窗口渲染器 stdin 不可用".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "主窗口渲染器 stdout 不可用".to_string())?;
    let generation = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    *HOST.lock().map_err(|_| "主窗口进程表锁损坏".to_string())? = Some(Host {
        generation,
        child,
        stdin,
    });
    let app_clone = app.clone();
    std::thread::spawn(move || reader_loop(app_clone, generation, stdout));
    Ok(())
}

fn send(msg: &MainToApp) -> bool {
    let Ok(mut guard) = HOST.lock() else {
        return false;
    };
    let Some(host) = guard.as_mut() else {
        return false;
    };
    write_msg(&mut host.stdin, msg).is_ok()
}

pub fn broadcast(app: &AppHandle) {
    let _ = app;
    let snapshot = main_state::build_snapshot();
    let _ = send(&MainToApp::Snapshot { snapshot });
}

pub fn component_progress(stage: &str, percent: u8, detail: &str) {
    let _ = send(&MainToApp::ComponentProgress {
        stage: stage.to_string(),
        percent,
        detail: detail.to_string(),
    });
}

fn component_status_info(s: &crate::local_engine::ComponentStatus) -> ComponentStatusInfo {
    ComponentStatusInfo {
        installed: s.installed,
        version: s.version.clone(),
        quant: s.quant.clone(),
        disk_bytes: s.disk_bytes,
        download_mb: s.download_mb,
        disk_mb: s.disk_mb,
    }
}

pub fn components_status_proto(s: &crate::local_engine::Status) -> ComponentsStatus {
    ComponentsStatus {
        runtime_installed: s.runtime_installed,
        runtime_bundled: s.runtime_bundled,
        runtime_download_mb: s.runtime_download_mb,
        ocr: component_status_info(&s.ocr),
        indra: component_status_info(&s.indra),
        translate: component_status_info(&s.translate),
        translate_runtime_bundled: s.translate_runtime_bundled,
        runtime_bytes: s.runtime_bytes,
    }
}

fn push_components_status(status: Result<crate::local_engine::Status, String>) {
    match status {
        Ok(s) => {
            let _ = send(&MainToApp::Components {
                status: Some(components_status_proto(&s)),
                error: None,
            });
        }
        Err(e) => {
            let _ = send(&MainToApp::Components {
                status: None,
                error: Some(e),
            });
        }
    }
}

fn refresh_components_status(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = tauri::async_runtime::spawn_blocking(move || {
            crate::local_engine::status(&app)
        })
        .await
        .map_err(|e| e.to_string());
        push_components_status(result);
    });
}

fn reader_loop(app: AppHandle, generation: u64, stdout: std::process::ChildStdout) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_msg::<AppToMain>(&mut reader) {
            Ok(Some(msg)) => handle_msg(&app, generation, msg),
            _ => break,
        }
    }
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
    if still_current {
        eprintln!("[gpui-main] 主窗口渲染器已退出");
    }
}


/// 按权限类型打开系统设置；macOS 屏幕录制会先触发系统授权请求，让应用出现在列表中
fn open_permission_settings(kind: &str) {
    #[cfg(target_os = "macos")]
    if kind == "screen_capture" {
        std::thread::spawn(|| {
            #[link(name = "CoreGraphics", kind = "framework")]
            extern "C" {
                // Boolean CGRequestScreenCaptureAccess(void)
                fn CGRequestScreenCaptureAccess() -> u8;
            }
            // SAFETY: 调用系统 CoreGraphics API，可能弹出系统授权提示
            let _ = unsafe { CGRequestScreenCaptureAccess() };
            std::thread::sleep(Duration::from_millis(250));
            let _ = std::process::Command::new("open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
                .spawn();
        });
        return;
    }
    let _ = kind;
}

fn handle_msg(app: &AppHandle, generation: u64, msg: AppToMain) {
    match msg {
        AppToMain::Ready => broadcast(app),
        AppToMain::HiddenAck { seq } => {
            if let Ok(mut acks) = ACKS.lock() {
                if let Some(tx) = acks.remove(&seq) {
                    let _ = tx.send(());
                }
            }
        }
        AppToMain::SaveSettings { settings } => {
            let merged = main_state::save_settings(app, settings);
            apply_settings_side_effects(app, &merged);
            broadcast(app);
        }
        AppToMain::PickFiles => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let picked = tauri::async_runtime::spawn_blocking(|| {
                    rfd::FileDialog::new()
                        .add_filter("图片文件", &["png", "jpg", "jpeg", "gif", "webp", "bmp"])
                        .set_title("选择图片文件")
                        .pick_files()
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                if picked.is_empty() {
                    return;
                }
                let paths: Vec<String> =
                    picked.into_iter().map(|p| p.to_string_lossy().to_string()).collect();
                append_and_recognize(&app, paths);
            });
        }
        AppToMain::AddFiles { paths } => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let valid = tauri::async_runtime::spawn_blocking(move || {
                    crate::filter_image_paths(paths)
                })
                .await
                .unwrap_or_default();
                if valid.is_empty() {
                    main_state::set_banner(Some(Feedback {
                        ok: false,
                        message: "仅支持拖入图片文件（PNG / JPG / JPEG / GIF / WebP / BMP）"
                            .to_string(),
                    }));
                    broadcast(&app);
                    return;
                }
                append_and_recognize(&app, valid);
            });
        }
        AppToMain::ClearFiles => main_state::set_files(app, Vec::new()),
        AppToMain::RemoveFile { index } => {
            let mut files = main_state::build_snapshot().files;
            if index < files.len() {
                files.remove(index);
                main_state::set_files(app, files);
            }
        }
        AppToMain::ClearCache => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Ok(Ok(msg)) =
                    tauri::async_runtime::spawn_blocking(crate::clear_temp_cache).await
                {
                    main_state::set_banner(Some(Feedback { ok: true, message: msg }));
                }
                main_state::clear_history(&app);
            });
        }
        AppToMain::RecognizeFile { index } => {
            let files = main_state::build_snapshot().files;
            if let Some(path) = files.get(index).cloned() {
                ocr_path(app, path);
            }
        }
        AppToMain::Translate { text, target } => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let settings = main_state::settings();
                let engine = settings.active_translation_plugin.clone();
                let target_name = if target.trim().is_empty() {
                    settings.language.translate_target.clone()
                } else {
                    target.clone()
                };
                let result =
                    main_state::run_translate(&app, &engine, &text, &target_name, &settings).await;
                main_state::record_translation(&app, result, &target_name);
            });
        }
        AppToMain::CopyText { text } => {
            tauri::async_runtime::spawn_blocking(move || {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(text);
                }
            });
        }
        AppToMain::RestoreHistory { id } => main_state::restore_history(app, &id),
        AppToMain::ClearHistory => main_state::clear_history(app),
        AppToMain::CheckUpdate => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                main_state::set_update(&app, "checking", None, -1, None);
                match app.updater() {
                    Ok(updater) => match updater.check().await {
                        Ok(Some(update)) => {
                            let version = update.version.clone();
                            if let Ok(mut pending) = PENDING_UPDATE.lock() {
                                *pending = Some(update);
                            }
                            main_state::set_update(
                                &app,
                                "available",
                                Some(version),
                                -1,
                                None,
                            );
                        }
                        Ok(None) => main_state::set_update(
                            &app,
                            "done",
                            None,
                            -1,
                            Some("已是最新版本".to_string()),
                        ),
                        Err(e) => main_state::set_update(
                            &app,
                            "error",
                            None,
                            -1,
                            Some(format!("检查更新失败：{e}")),
                        ),
                    },
                    Err(e) => main_state::set_update(
                        &app,
                        "error",
                        None,
                        -1,
                        Some(format!("检查更新失败：{e}")),
                    ),
                }
            });
        }
        AppToMain::InstallUpdate => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let update = PENDING_UPDATE.lock().ok().and_then(|mut p| p.take());
                let Some(update) = update else {
                    main_state::set_update(&app, "error", None, -1, Some("没有待安装的更新".to_string()));
                    return;
                };
                let version = update.version.clone();
                main_state::set_update(&app, "downloading", Some(version.clone()), -1, None);
                let app_progress = app.clone();
                let version_cb = version.clone();
                let mut total: u64 = 0;
                let mut done: u64 = 0;
                let result = update
                    .download_and_install(
                        move |chunk, content_len| {
                            if let Some(len) = content_len {
                                if total == 0 {
                                    total = len;
                                }
                            }
                            done += chunk as u64;
                            let percent = if total > 0 {
                                ((done * 100) / total).min(99) as i32
                            } else {
                                -1
                            };
                            let _ = app_progress.emit("gpui-update-progress", percent);
                            // 节流不必要的频繁广播：只在整百分比变化时推送
                            if let Ok(mut rt) = UPDATE_PROGRESS_LOCK.lock() {
                                if *rt != percent {
                                    *rt = percent;
                                    drop(rt);
                                    main_state::set_update(
                                        &app_progress,
                                        "downloading",
                                        Some(version_cb.clone()),
                                        percent,
                                        None,
                                    );
                                }
                            }
                        },
                        || {},
                    )
                    .await;
                match result {
                    Ok(()) => {
                        main_state::set_update(
                            &app,
                            "installing",
                            Some(version),
                            100,
                            Some("安装完成，正在重启…".to_string()),
                        );
                        app.restart();
                    }
                    Err(e) => main_state::set_update(
                        &app,
                        "error",
                        None,
                        -1,
                        Some(format!("安装更新失败：{e}")),
                    ),
                }
            });
        }
        AppToMain::DismissUpdate => {
            if let Ok(mut pending) = PENDING_UPDATE.lock() {
                *pending = None;
            }
            main_state::set_update(app, "idle", None, -1, None);
        }
        AppToMain::StartScreenshot { mode } => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = crate::start_snipaste_by_mode(&app, &mode) {
                    crate::emit_snipaste_error(&app, e);
                }
            });
        }
        AppToMain::ShotAction { target, action } => {
            let app = app.clone();
            let generation_ok = HOST
                .lock()
                .ok()
                .map(|g| g.as_ref().map(|h| h.generation) == Some(generation))
                .unwrap_or(false);
            if !generation_ok {
                return;
            }
            tauri::async_runtime::spawn(async move {
                let result = shot_action(&app, &target, &action).await;
                match result {
                    Ok(msg) => main_state::set_banner(
                        Some(Feedback {
                            ok: true,
                            message: msg,
                        }),
                    ),
                    Err(msg) => main_state::set_banner(Some(Feedback {
                        ok: false,
                        message: msg,
                    })),
                }
                broadcast(&app);
            });
        }
        AppToMain::OpenPermissionSettings { kind } => {
            main_state::set_permission_prompt(None);
            open_permission_settings(&kind);
            broadcast(app);
        }
        AppToMain::DismissPermission => {
            main_state::set_permission_prompt(None);
            broadcast(app);
        }
        AppToMain::RefreshComponents => {
            refresh_components_status(app);
        }
        AppToMain::InstallComponent { component, quant } => {
            let app = app.clone();
            let component_for_task = component.clone();
            tauri::async_runtime::spawn(async move {
                let result =
                    crate::install_local_component_impl(&app, component_for_task, quant).await;
                let (ok, message) = match result {
                    Ok(msg) => (true, msg),
                    Err(e) => (false, format!("安装失败：{e}")),
                };
                let _ = send(&MainToApp::ComponentDone {
                    component,
                    ok,
                    message,
                });
                refresh_components_status(&app);
            });
        }
        AppToMain::RemoveComponent { component } => {
            let app = app.clone();
            let component_for_task = component.clone();
            tauri::async_runtime::spawn(async move {
                let app_block = app.clone();
                let result = tauri::async_runtime::spawn_blocking(move || {
                    crate::remove_local_component_impl(&app_block, component_for_task)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
                let (ok, message) = match result {
                    Ok(msg) => (true, msg),
                    Err(e) => (false, format!("移除失败：{e}")),
                };
                let _ = send(&MainToApp::ComponentDone {
                    component,
                    ok,
                    message,
                });
                refresh_components_status(&app);
            });
        }
        AppToMain::ListModels {
            plugin_id,
            base_url,
            api_key,
            provider,
        } => {
            tauri::async_runtime::spawn(async move {
                let (models, error) =
                    match crate::api::list_models(&base_url, &api_key, &provider).await {
                        Ok(list) => (Some(list), None),
                        Err(e) => (None, Some(e.to_string())),
                    };
                let _ = send(&MainToApp::Models {
                    plugin_id,
                    models,
                    error,
                });
            });
        }
        AppToMain::HideWindow => {}
        AppToMain::Quit => crate::exit_now(app),
    }
}

static UPDATE_PROGRESS_LOCK: Lazy<Mutex<i32>> = Lazy::new(|| Mutex::new(-2));

fn apply_settings_side_effects(app: &AppHandle, settings: &MainSettings) {
    let mut banner = None;
    if let Err(e) = crate::set_autostart(app.clone(), settings.startup.auto_start) {
        banner = Some(Feedback {
            ok: false,
            message: format!("开机自启同步失败：{e}"),
        });
    }
    crate::set_tray_behavior(
        app.clone(),
        settings.quick_action.close_action == "最小化到托盘",
        settings.quick_action.tray_click == "显示窗口",
    );
    crate::set_dock_hidden(app.clone(), settings.quick_action.dock_icon == "隐藏");
    let mut map = HashMap::new();
    for (action, combo) in [
        ("screenshot", settings.shortcuts.screenshot.as_str()),
        ("copy", settings.shortcuts.copy.as_str()),
        ("translate", settings.shortcuts.translate.as_str()),
    ] {
        if !combo.trim().is_empty() {
            map.insert(action.to_string(), combo.to_string());
        }
    }
    let results = crate::register_shortcuts(app.clone(), map);
    let labels: HashMap<&str, &str> = [
        ("screenshot", "截图识别"),
        ("copy", "复制文本"),
        ("translate", "翻译"),
        ("snipaste-pin-through-release", "解除贴图穿透"),
    ]
    .into_iter()
    .collect();
    let mut issues = Vec::new();
    for r in results {
        if !r.ok {
            let label = labels.get(r.action.as_str()).copied().unwrap_or(r.action.as_str());
            issues.push(Feedback {
                ok: false,
                message: format!(
                    "{label}热键{}",
                    r.error.unwrap_or_else(|| "注册失败".to_string())
                ),
            });
        }
    }
    main_state::set_shortcut_issues(issues);
    main_state::set_banner(banner);
}

async fn shot_action(app: &AppHandle, target: &str, action: &str) -> Result<String, String> {
    match target {
        "last" => {
            let path = crate::snipaste::SnipasteManager::get_last_screenshot()
                .ok_or_else(|| "没有可用截图".to_string())?;
            match action {
                "save" => {
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let saved = crate::snipaste_save_screenshot(bytes)?;
                    Ok(format!("已保存到 {saved}"))
                }
                "copy" => {
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    crate::snipaste_copy_to_clipboard(bytes)?;
                    Ok("已复制到剪贴板".to_string())
                }
                "pin" => {
                    crate::snipaste_pin_last_screenshot(app.clone()).await?;
                    Ok("已贴到屏幕".to_string())
                }
                "ocr" => {
                    ocr_path(app, path);
                    Ok("正在识别…".to_string())
                }
                other => Err(format!("未知动作: {other}")),
            }
        }
        "long" => match action {
            "save" => {
                let p = tauri::async_runtime::spawn_blocking(crate::scroll_capture::save_result_to_desktop)
                    .await
                    .map_err(|e| e.to_string())??;
                Ok(format!("已保存到 {p}"))
            }
            "copy" => {
                tauri::async_runtime::spawn_blocking(crate::scroll_capture::copy_result_to_clipboard)
                    .await
                    .map_err(|e| e.to_string())??;
                Ok("已复制到剪贴板".to_string())
            }
            "pin" => {
                crate::scroll_capture::pin_result(app).await?;
                Ok("已贴到屏幕".to_string())
            }
            "ocr" => {
                crate::scroll_capture::ocr_result(app)?;
                Ok("正在识别…".to_string())
            }
            "clear" => {
                crate::scroll_capture::clear_preview_cache();
                Ok("已清除长截图结果".to_string())
            }
            other => Err(format!("未知动作: {other}")),
        },
        other => Err(format!("未知目标: {other}")),
    }
}

fn append_and_recognize(app: &AppHandle, paths: Vec<String>) {
    for p in &paths {
        let _ = crate::allow_image_path(app, p);
    }
    let mut files = main_state::build_snapshot().files;
    for p in &paths {
        if !files.iter().any(|f| f == p) {
            files.push(p.clone());
        }
    }
    let first = paths[0].clone();
    main_state::set_files(app, files);
    ocr_path(app, first);
}

/// 对指定图片跑当前 OCR 引擎并写入结果/历史，随后唤起主窗口
pub fn ocr_path(app: &AppHandle, path: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = crate::allow_image_path(&app, &path);
        main_state::set_processing(&app, true);
        let settings = main_state::settings();
        let text = main_state::run_ocr(&app, &settings.active_ocr_plugin, &path, &settings).await;
        let auto_copy = main_state::record_ocr_success(&app, text.clone());
        if auto_copy {
            let _ = tauri::async_runtime::spawn_blocking(move || {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(text);
                }
            })
            .await;
        }
        present(&app);
    });
}

pub fn set_banner(banner: Feedback) {
    main_state::set_banner(Some(banner));
    // 没有 app handle 时仅更新状态，下一次快照带出
}

pub fn present(app: &AppHandle) {
    if !send(&MainToApp::RestoreWindow) {
        // 渲染器异常退出后：尝试重新拉起 GPUI 主窗口；失败再回退 WebView
        if enabled() && start(app).is_ok() {
            return;
        }
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.show();
            let _ = win.unminimize();
            let _ = win.set_focus();
        }
    }
}

pub fn hide_for_capture(app: &AppHandle) -> Result<(), String> {
    let seq = NEXT_HIDE_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    if let Ok(mut acks) = ACKS.lock() {
        acks.insert(seq, tx);
    }
    if !send(&MainToApp::HideForCapture { seq }) {
        if let Ok(mut acks) = ACKS.lock() {
            acks.remove(&seq);
        }
        return Err("主窗口渲染器未运行".to_string());
    }
    let _ = rx.recv_timeout(Duration::from_millis(1200));
    let _ = app;
    Ok(())
}

pub fn set_sharing_readonly(app: &AppHandle, readonly: bool) {
    let _ = app;
    let _ = send(&MainToApp::SetSharing { readonly });
}

pub fn shutdown() {
    let host = HOST.lock().ok().and_then(|mut guard| guard.take());
    let Some(mut host) = host else {
        return;
    };
    let _ = write_msg(&mut host.stdin, &MainToApp::Shutdown);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_host_reports_fallback_and_broadcast_is_noop() {
        assert!(!send(&MainToApp::RestoreWindow));
        assert!(!crate::gpui_main::active());
    }
}
