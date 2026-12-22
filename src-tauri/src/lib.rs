pub use moment_shell::api;
mod host;
mod legacy_migration;
mod updater;
#[cfg(windows)]
pub use moment_shell::dxgi_capture;
mod gpui_main;
mod gpui_overlay;
mod gpui_pin;
mod gpui_scroll;
mod local_engine;
mod main_state;
pub use moment_shell::overlay;
mod recognizer;
mod scroll_capture;
mod translate_engine;
pub use moment_shell::{scroll_stitch, snipaste};

use crate::host::Host;
use chrono::Local;
use moment_shell::autostart::Autostart;
use moment_shell::hotkeys::{Hotkeys, ShortcutRegistration};
use moment_shell::single_instance::SingleInstance;
use moment_shell::tray::{Tray, TrayEvent};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

struct HotkeyStore(Mutex<Option<Hotkeys>>);
// Hotkey manager 在 GPUI 主线程创建；注册/轮询从宿主线程调用，按 Windows 消息队列语义使用。
unsafe impl Send for HotkeyStore {}
unsafe impl Sync for HotkeyStore {}
static HOTKEYS: Lazy<HotkeyStore> = Lazy::new(|| HotkeyStore(Mutex::new(None)));

fn is_newer(started: Option<std::time::SystemTime>, now: Option<std::time::SystemTime>) -> bool {
    match (started, now) {
        (Some(started), Some(now)) => now > started,
        _ => false,
    }
}

pub(crate) fn filter_image_paths<I: IntoIterator<Item = String>>(paths: I) -> Vec<String> {
    paths
        .into_iter()
        .filter(|p| {
            let path = std::path::Path::new(p);
            path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
                    .unwrap_or(false)
        })
        .collect()
}

/// 校验 OCR 目标文件：仅允许「受管临时目录内的会话产物」或「用户显式选择/拖放过的文件」。
fn ensure_image_readable(app: &Host, image_path: &str) -> Result<(), String> {
    let canon = std::path::PathBuf::from(image_path)
        .canonicalize()
        .map_err(|_| format!("文件不存在或不可读：{image_path}"))?;
    if let Ok(managed) = snipaste::managed_temp_dir().canonicalize() {
        if canon.starts_with(&managed) {
            return Ok(());
        }
    }
    let allowed = app.state().allowed_image_paths.lock().unwrap();
    if allowed.contains(&canon) {
        return Ok(());
    }
    Err("仅允许识别用户选择的文件或本次会话的截图".to_string())
}

pub(crate) fn allow_image_path(app: &Host, path: &str) -> Result<(), String> {
    let canon = std::path::PathBuf::from(path)
        .canonicalize()
        .map_err(|_| format!("文件不存在或不可读：{path}"))?;
    app.state().allowed_image_paths.lock().unwrap().insert(canon);
    Ok(())
}

pub(crate) fn start_snipaste_by_mode(app: &Host, mode: &str) -> Result<(), String> {
    let mode = match mode {
        "instant" => SnipasteMode::Instant,
        _ => SnipasteMode::Toolbar,
    };
    start_overlay_session(app, mode)
}

pub(crate) fn emit_snipaste_error(app: &Host, message: String) {
    if gpui_main::active() {
        gpui_main::set_banner(overlay_proto::Feedback {
            ok: false,
            message: message.clone(),
        });
        gpui_main::broadcast(app);
        gpui_main::present(app);
    } else {
        eprintln!("[snipaste] {message}");
    }
}

pub(crate) fn deliver_ocr_request(app: &Host, path: String) {
    if gpui_main::active() {
        gpui_main::ocr_path(app, path);
    }
}

pub(crate) async fn ocr_paddleocr(app: Host, image_path: String) -> Result<String, String> {
    ensure_image_readable(&app, &image_path)?;
    let r = crate::host::spawn_blocking(move || {
        recognizer::run_script(
            &app,
            local_engine::Component::Ocr,
            "paddleocr_recognize.py",
            &image_path,
        )
    })
    .await;
    match r {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn get_local_components_status(app: Host) -> local_engine::Status {
    local_engine::status(&app)
}

static COMPONENT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn install_local_component_impl(
    app: &Host,
    component: String,
    quant: Option<String>,
) -> Result<String, String> {
    let Ok(_guard) = COMPONENT_LOCK.try_lock() else {
        return Err("另一个组件正在安装或移除，请稍后再试".to_string());
    };
    if component == "translate" {
        return translate_engine::install(app, quant.as_deref())
            .await
            .map_err(|e| e.to_string());
    }
    let component = local_engine::Component::parse(&component).map_err(|e| e.to_string())?;
    let scripts_dir = overlay::scripts_dir().ok_or("找不到随应用分发的脚本")?;
    local_engine::install(app, component, &scripts_dir)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) fn remove_local_component_impl(
    app: &Host,
    component: String,
) -> Result<String, String> {
    let Ok(_guard) = COMPONENT_LOCK.try_lock() else {
        return Err("另一个组件正在安装或移除，请稍后再试".to_string());
    };
    if component == "translate" {
        return translate_engine::remove(app).map_err(|e| e.to_string());
    }
    let component = local_engine::Component::parse(&component).map_err(|e| e.to_string())?;
    let (freed, runtime_removed) =
        local_engine::remove_component(app, component).map_err(|e| e.to_string())?;
    Ok(if runtime_removed {
        format!(
            "已移除{}，并清理了不再需要的运行时，共释放 {:.0} MB",
            component.label(),
            freed as f64 / 1_048_576.0
        )
    } else {
        format!(
            "已移除{}，释放 {:.0} MB",
            component.label(),
            freed as f64 / 1_048_576.0
        )
    })
}

pub(crate) async fn ocr_rapidocr(app: Host, image_path: String) -> Result<String, String> {
    ensure_image_readable(&app, &image_path)?;
    let r = crate::host::spawn_blocking(move || {
        recognizer::run_script(
            &app,
            local_engine::Component::Ocr,
            "rapidocr_recognize.py",
            &image_path,
        )
    })
    .await;
    match r {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) async fn ocr_indra(app: Host, image_path: String) -> Result<String, String> {
    ensure_image_readable(&app, &image_path)?;
    let r = crate::host::spawn_blocking(move || {
        recognizer::run_script(
            &app,
            local_engine::Component::Indra,
            "indra_recognize.py",
            &image_path,
        )
    })
    .await;
    match r {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) async fn ocr_openai(
    app: Host,
    api_key: String,
    image_path: String,
    model: String,
    max_tokens: u32,
) -> Result<String, String> {
    ensure_image_readable(&app, &image_path)?;
    let b64 = api::image_to_base64(&image_path).map_err(|e| e.to_string())?;
    api::call_openai_vision(&api_key, &b64, &model, max_tokens)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn ocr_ollama(
    app: Host,
    endpoint: String,
    model: String,
    image_path: String,
) -> Result<String, String> {
    ensure_image_readable(&app, &image_path)?;
    let b64 = api::image_to_base64(&image_path).map_err(|e| e.to_string())?;
    api::call_ollama(&endpoint, &model, &b64)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn ocr_custom_vision(
    app: Host,
    base_url: String,
    api_key: String,
    model: String,
    image_path: String,
    max_tokens: u32,
) -> Result<String, String> {
    ensure_image_readable(&app, &image_path)?;
    let b64 = api::image_to_base64(&image_path).map_err(|e| e.to_string())?;
    api::call_custom_vision(&base_url, &api_key, &model, &b64, max_tokens)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn translate_google(text: String, target_lang: String) -> Result<String, String> {
    api::call_google_translate(&text, &target_lang)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn translate_hymt(
    app: Host,
    text: String,
    target_lang: String,
) -> Result<String, String> {
    translate_engine::translate(&app, &text, &target_lang)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn translate_claude(
    base_url: String,
    api_key: String,
    model: String,
    text: String,
    target_lang: String,
) -> Result<String, String> {
    api::call_claude_translate(&base_url, &api_key, &model, &text, &target_lang)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn ocr_claude(
    app: Host,
    base_url: String,
    api_key: String,
    model: String,
    image_path: String,
    max_tokens: u32,
) -> Result<String, String> {
    ensure_image_readable(&app, &image_path)?;
    let b64 = api::image_to_base64(&image_path).map_err(|e| e.to_string())?;
    api::call_claude_vision(&base_url, &api_key, &model, &b64, max_tokens)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn translate_custom(
    base_url: String,
    api_key: String,
    model: String,
    text: String,
    target_lang: String,
) -> Result<String, String> {
    api::call_custom_translate(&base_url, &api_key, &model, &text, &target_lang)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) fn set_autostart(app: &Host, enable: bool) -> Result<(), String> {
    let auto = Autostart::new("moment-ocr", &app.exe().display().to_string())?;
    if !enable {
        return auto.disable();
    }
    auto.enable()?;
    if !auto.is_enabled() {
        return Err("开机自启没有写入系统，可能被杀毒软件拦截，请检查启动项".to_string());
    }
    Ok(())
}

pub(crate) fn get_autostart(app: &Host) -> bool {
    Autostart::new("moment-ocr", &app.exe().display().to_string())
        .map(|a| a.is_enabled())
        .unwrap_or(false)
}

pub(crate) fn register_shortcuts(
    _app: &Host,
    shortcuts: HashMap<String, String>,
) -> Vec<ShortcutRegistration> {
    let entries: Vec<(String, String)> = shortcuts.into_iter().collect();
    let guard = HOTKEYS.0.lock();
    match guard {
        Ok(mut store) => match store.as_mut() {
            Some(hotkeys) => {
                let results = hotkeys.register_all(&entries);
                for r in &results {
                    eprintln!("[host] shortcut {} ok={} error={:?}", r.action, r.ok, r.error);
                }
                results
            }
            None => vec![ShortcutRegistration {
                action: "shortcuts".to_string(),
                ok: false,
                error: Some("快捷键管理器未初始化".to_string()),
            }],
        },
        Err(_) => vec![ShortcutRegistration {
            action: "shortcuts".to_string(),
            ok: false,
            error: Some("快捷键状态锁损坏".to_string()),
        }],
    }
}

pub(crate) fn set_tray_behavior(app: &Host, close_to_tray: bool, show_on_click: bool) {
    let state = app.state();
    state.close_to_tray.store(close_to_tray, Ordering::SeqCst);
    state.show_on_tray_click.store(show_on_click, Ordering::SeqCst);
}

pub(crate) fn set_dock_hidden(app: &Host, hidden: bool) {
    app.set_dock_hidden(hidden);
}

pub(crate) fn clear_temp_cache() -> Result<String, String> {
    use std::fs;
    let t = snipaste::managed_temp_dir();
    if t.exists() {
        fs::remove_dir_all(&t).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&t).map_err(|e| e.to_string())?;
    Ok("已清除临时缓存".to_string())
}

fn show_main_window(app: &Host) {
    if gpui_main::active() {
        gpui_main::present(app);
    } else if let Err(e) = gpui_main::start(app) {
        eprintln!("[gpui-main] 启动失败: {e}");
    }
}

fn exit_now(app: &Host) -> ! {
    app.state().quitting.store(true, Ordering::SeqCst);
    gpui_main::shutdown();
    gpui_overlay::shutdown();
    gpui_pin::shutdown_all();
    gpui_scroll::shutdown();
    std::process::exit(0);
}

// ============ Snipaste 截图功能 ============

const OVERLAY_IDLE_TIMEOUT_SECS: u64 = 120;
static SESSION_SEQ: AtomicU64 = AtomicU64::new(0);
static SESSION_LOCK: AtomicBool = AtomicBool::new(false);
static GPUI_SESSION_ID: AtomicU64 = AtomicU64::new(1);
static SESSION_MODE: AtomicU8 = AtomicU8::new(0);

fn mode_code(mode: SnipasteMode) -> u8 {
    match mode {
        SnipasteMode::Instant => 1,
        SnipasteMode::Toolbar => 2,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum SnipasteMode {
    Instant,
    Toolbar,
}

fn smoke_fake_capture() -> bool {
    std::env::var("MOMENTOCR_SMOKE_INSTANT").is_ok()
        && std::env::var("MOMENTOCR_SMOKE_FAKE_CAPTURE").is_ok()
}

fn smoke_frames(infos: &[snipaste::MonitorInfo]) -> Vec<snipaste::Frame> {
    infos
        .iter()
        .map(|m| {
            let (w, h) = (m.width, m.height);
            let mut data = vec![0u8; (w as usize) * (h as usize) * 4];
            let (pixels, _) = data.as_chunks_mut::<4>();
            for (i, px) in pixels.iter_mut().enumerate() {
                px[0] = (i % 256) as u8;
                px[1] = ((i / (w as usize).max(1)) % 256) as u8;
                px[2] = 180;
                px[3] = 255;
            }
            snipaste::Frame::from_bgra(w, h, data).expect("smoke frame 尺寸匹配")
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn preflight_screen_capture() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> u8;
    }
    unsafe { CGPreflightScreenCaptureAccess() != 0 }
}

fn teardown_session_hidden(app: &Host) {
    gpui_overlay::dismiss();
    #[cfg(target_os = "macos")]
    gpui_main::set_sharing_readonly(app, true);
    snipaste::clear_session();
    SESSION_SEQ.fetch_add(1, Ordering::SeqCst);
    SESSION_LOCK.store(false, Ordering::SeqCst);
    SESSION_MODE.store(0, Ordering::SeqCst);
}

fn teardown_session(app: &Host) {
    teardown_session_hidden(app);
    if gpui_main::active() {
        gpui_main::present(app);
    }
}

pub(crate) fn cancel_session(app: &Host) {
    teardown_session(app);
}

fn start_idle_timeout(app: &Host) {
    let handle = app.clone();
    let seq = SESSION_SEQ.load(Ordering::SeqCst);
    crate::host::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if SESSION_SEQ.load(Ordering::SeqCst) != seq {
                return;
            }
            if snipaste::activity_elapsed_secs() >= OVERLAY_IDLE_TIMEOUT_SECS {
                cancel_session(&handle);
                return;
            }
        }
    });
}

fn start_overlay_session(app: &Host, mode: SnipasteMode) -> Result<(), String> {
    if SESSION_LOCK
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("截图会话已在进行中".to_string());
    }
    let result = start_overlay_session_inner(app, mode);
    if result.is_err() {
        SESSION_LOCK.store(false, Ordering::SeqCst);
    }
    result
}

fn timing_log(t0: Instant, stage: &str) {
    use std::io::Write;
    let dir = snipaste::managed_temp_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("momentocr-timing.log"))
    else {
        return;
    };
    let _ = writeln!(f, "{:>6} ms  {}", t0.elapsed().as_millis(), stage);
}

fn geom_log(msg: &str) {
    use std::io::Write;
    let dir = snipaste::managed_temp_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("momentocr-overlay-geom.log"))
    else {
        return;
    };
    let _ = writeln!(f, "{msg}");
}

fn capture_session_frames(t0: Instant) -> Option<Vec<snipaste::Frame>> {
    let frames = match snipaste::capture_all_monitors() {
        Ok(frames) => frames,
        Err(_) => return None,
    };
    timing_log(t0, "capture done");
    geom_log(&format!(
        "frames: {:?}",
        frames.iter().map(|f| (f.width, f.height)).collect::<Vec<_>>()
    ));
    Some(frames)
}

fn start_overlay_session_inner(app: &Host, mode: SnipasteMode) -> Result<(), String> {
    if scroll_capture::session_active() {
        return Err("长截图进行中，请先完成或取消".to_string());
    }
    let t0 = Instant::now();
    snipaste::clear_session();
    snipaste::touch_activity();
    let smoke_fake = smoke_fake_capture();

    #[cfg(target_os = "macos")]
    if !smoke_fake && !preflight_screen_capture() {
        if gpui_main::active() {
            main_state::set_permission_prompt(Some("screen_capture".to_string()));
            gpui_main::broadcast(app);
            gpui_main::present(app);
        }
        return Err(
            "需要「屏幕录制」权限：请到 系统设置 → 隐私与安全性 → 屏幕录制 勾选 MomentOCR 后重试"
                .to_string(),
        );
    }
    #[cfg(target_os = "macos")]
    if !smoke_fake && gpui_main::active() {
        main_state::set_permission_prompt(None);
        gpui_main::broadcast(app);
    }

    let cursor = app.cursor_position()?;

    let infos: Vec<snipaste::MonitorInfo> =
        snipaste::enumerate_monitors().map_err(|e: anyhow::Error| e.to_string())?;
    geom_log(&format!(
        "session start: cursor=({:.0},{:.0}) monitors={:?} screens={:?}",
        cursor.0,
        cursor.1,
        infos
            .iter()
            .map(|m| (m.x, m.y, m.width, m.height, m.scale))
            .collect::<Vec<_>>(),
        snipaste::screen_infos()
    ));

    let monitors: Vec<snipaste::SessionMonitor> = infos
        .iter()
        .map(|m| snipaste::SessionMonitor {
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
            scale: m.scale,
            path: String::new(),
        })
        .collect();

    let cursor_index = monitors
        .iter()
        .position(|m| {
            cursor.0 >= m.x as f64
                && cursor.0 < (m.x + m.width as i32) as f64
                && cursor.1 >= m.y as f64
                && cursor.1 < (m.y + m.height as i32) as f64
        })
        .unwrap_or(0);

    snipaste::set_session_monitors(monitors);
    snipaste::set_session_instant(mode == SnipasteMode::Instant);
    SESSION_MODE.store(mode_code(mode), Ordering::SeqCst);

    if gpui_main::active() {
        if let Err(e) = gpui_main::hide_for_capture(app) {
            teardown_session(app);
            return Err(e);
        }
    }

    let captured = if smoke_fake {
        let fake = smoke_frames(&infos);
        timing_log(t0, "smoke fake frames");
        Some(fake)
    } else {
        capture_session_frames(t0)
    };
    let Some(frames) = captured else {
        teardown_session(app);
        return Err("抓屏失败".to_string());
    };
    snipaste::set_session_frames(frames.clone());

    let session_id = GPUI_SESSION_ID.fetch_add(1, Ordering::SeqCst);
    if let Err(e) = gpui_overlay::start(app, session_id, mode, cursor_index, &infos, &frames, t0) {
        teardown_session(app);
        return Err(e);
    }
    let seq = SESSION_SEQ.load(Ordering::SeqCst);
    let png_frames = frames.clone();
    crate::host::spawn_blocking(move || {
        save_session_pngs(png_frames, cursor_index, seq);
    });
    let app_timeout = app.clone();
    crate::host::spawn(async move {
        tokio::time::sleep(gpui_overlay::ready_timeout()).await;
        if gpui_overlay::timeout_if_pending(session_id) {
            teardown_session(&app_timeout);
            emit_snipaste_error(&app_timeout, "截图渲染超时，请重试".to_string());
        }
    });
    timing_log(t0, "gpui overlay prepared");
    start_idle_timeout(app);
    Ok(())
}

fn save_session_pngs(frames: Vec<snipaste::Frame>, cursor_index: usize, seq: u64) {
    for (i, frame) in frames.into_iter().enumerate() {
        if SESSION_SEQ.load(Ordering::SeqCst) != seq {
            return;
        }
        if let Ok(png) = snipaste::encode_png(&frame) {
            if SESSION_SEQ.load(Ordering::SeqCst) != seq {
                return;
            }
            let path = snipaste::SnipasteManager::generate_temp_path("snipaste");
            if snipaste::SnipasteManager::save_to_file(&png, &path).is_ok() {
                let path_str = path.to_string_lossy().to_string();
                snipaste::set_session_monitor_path(i, path_str.clone());
                if i == cursor_index {
                    snipaste::SnipasteManager::set_last_screenshot(path_str.clone());
                    snipaste::push_history(path_str);
                }
            }
        }
    }
}

pub(crate) fn snipaste_save_screenshot(data: Vec<u8>) -> Result<String, String> {
    let save_path = {
        let desktop = dirs::desktop_dir().ok_or("无法获取桌面路径")?;
        desktop.join(format!(
            "screenshot_{}.png",
            Local::now().format("%Y%m%d_%H%M%S")
        ))
    };
    snipaste::SnipasteManager::save_to_file(&data, &save_path).map_err(|e| e.to_string())?;
    Ok(save_path.to_string_lossy().to_string())
}

pub(crate) fn snipaste_copy_to_clipboard(data: Vec<u8>) -> Result<(), String> {
    let img = screenshots::image::load_from_memory(&data).map_err(|e| e.to_string())?;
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

pub(crate) async fn snipaste_pin_last_screenshot(app: Host) -> Result<(), String> {
    let path = snipaste::SnipasteManager::get_last_screenshot().ok_or("没有可用截图")?;
    let app_geom = app.clone();
    let (image_data, px, py, pw, ph) =
        crate::host::spawn_blocking(move || -> Result<(String, f64, f64, f64, f64), String> {
            let data = std::fs::read(&path).map_err(|e| e.to_string())?;
            let img = screenshots::image::load_from_memory(&data).map_err(|e| e.to_string())?;
            let (w, h) = img.to_rgba8().dimensions();
            use base64::Engine;
            let image_data = base64::engine::general_purpose::STANDARD.encode(&data);
            drop(data);
            let cursor = app_geom.cursor_position()?;
            let monitors =
                snipaste::enumerate_monitors().map_err(|e: anyhow::Error| e.to_string())?;
            let mon = monitors
                .iter()
                .find(|m| {
                    cursor.0 >= m.x as f64
                        && cursor.0 < (m.x + m.width as i32) as f64
                        && cursor.1 >= m.y as f64
                        && cursor.1 < (m.y + m.height as i32) as f64
                })
                .or_else(|| monitors.first())
                .ok_or("找不到可用屏幕")?;
            let zoom = ((mon.height as f64 * 0.82) / h as f64)
                .min((mon.width as f64 * 0.82) / w as f64)
                .min(1.0);
            let pw = (w as f64 * zoom).round().max(40.0);
            let ph = (h as f64 * zoom).round().max(40.0);
            let px = mon.x as f64 + ((mon.width as f64 - pw) / 2.0).max(0.0);
            let py = mon.y as f64 + ((mon.height as f64 - ph) / 2.0).max(0.0);
            Ok((image_data, px, py, pw, ph))
        })
        .await
        .map_err(|e| format!("贴图任务异常：{e}"))??;

    snipaste_create_pin(app.clone(), image_data, px, py, pw, ph).await
}

pub(crate) async fn snipaste_create_pin(
    app: Host,
    image_data: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD
        .decode(&image_data)
        .map_err(|e| e.to_string())?;

    let path = snipaste::SnipasteManager::generate_temp_path("pin");
    snipaste::SnipasteManager::save_to_file(&data, &path)
        .map_err(|e: anyhow::Error| e.to_string())?;

    let px = x.round();
    let py = y.round();
    let pw = (width.round().max(40.0)) as u32;
    let ph = (height.round().max(40.0)) as u32;

    let id = snipaste::next_pin_id();
    let label = format!("pin-{}", id);
    snipaste::insert_pin(
        &label,
        snipaste::PinData {
            image_data,
            x: px,
            y: py,
            width: pw as f64,
            height: ph as f64,
            visible: true,
        },
    );
    if !gpui_pin::enabled() {
        snipaste::remove_pin(&label);
        return Err("贴图渲染器不可用".to_string());
    }
    let scale = snipaste::enumerate_monitors()
        .ok()
        .and_then(|ms| {
            ms.into_iter()
                .find(|m| {
                    px >= m.x as f64
                        && px < (m.x + m.width as i32) as f64
                        && py >= m.y as f64
                        && py < (m.y + m.height as i32) as f64
                })
                .map(|m| m.scale)
        })
        .unwrap_or(1.0);
    if let Err(e) = gpui_pin::spawn(
        &label,
        &path.to_string_lossy(),
        px as i32,
        py as i32,
        pw,
        ph,
        scale,
    ) {
        snipaste::remove_pin(&label);
        return Err(format!("贴图窗口启动失败: {e}"));
    }
    let _ = app;
    Ok(())
}

fn handle_hotkey_action(app: &Host, action: &str) {
    eprintln!("[host] hotkey action={action}");
    match action {
        "screenshot" => {
            let handle = app.clone();
            crate::host::spawn_blocking(move || {
                if let Err(e) = start_overlay_session(&handle, SnipasteMode::Instant) {
                    if !e.contains("已在进行中") {
                        emit_snipaste_error(&handle, e);
                    }
                }
            });
        }
        "snipaste" => {
            let handle = app.clone();
            crate::host::spawn_blocking(move || {
                if let Err(e) = start_overlay_session(&handle, SnipasteMode::Toolbar) {
                    if !e.contains("已在进行中") {
                        emit_snipaste_error(&handle, e);
                    }
                }
            });
        }
        "snipaste-pin-through-release" => {
            gpui_pin::release_all_through();
        }
        "copy" | "translate" => {
            gpui_main::shortcut(app, action);
        }
        _ => {}
    }
}

fn handle_tray_event(app: &Host, event: TrayEvent) {
    match event {
        TrayEvent::Menu(id) if id == "screenshot" => {
            handle_hotkey_action(app, "screenshot");
        }
        TrayEvent::Menu(id) if id == "show" => {
            show_main_window(app);
        }
        TrayEvent::Menu(id) if id == "quit" => {
            exit_now(app);
        }
        TrayEvent::LeftClick => {
            if app.state().show_on_tray_click.load(Ordering::SeqCst) {
                show_main_window(app);
            }
        }
        _ => {}
    }
}

/// 纯 Rust 宿主入口：GPUI headless 事件循环 + 托盘/全局热键/单实例/自启。
pub fn run() {
    let host = match Host::new() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("[host] 初始化失败: {e}");
            return;
        }
    };
    overlay::set_resource_dir(host.resource_dir().to_path_buf());
    main_state::init(&host);
    match legacy_migration::try_migrate(&host) {
        Ok(true) => eprintln!("[host] 已从旧 WebView 数据迁移设置与历史"),
        Ok(false) => {}
        Err(e) => eprintln!("[host] 旧数据迁移失败: {e}"),
    }

    let Some(single) = SingleInstance::acquire("com.momentocr.app").unwrap_or_else(|e| {
        eprintln!("[host] 单实例初始化失败: {e}");
        None
    }) else {
        return;
    };

    let host_for_loop = host.clone();
    gpui_platform::headless()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            let icon = {
                let bytes = include_bytes!("../icons/128x128.png");
                match image::load_from_memory(bytes) {
                    Ok(img) => {
                        let rgba = img.to_rgba8();
                        let (w, h) = rgba.dimensions();
                        match Tray::new(rgba.into_raw(), w, h) {
                            Ok(tray) => {
                                std::mem::forget(tray);
                                true
                            }
                            Err(e) => {
                                eprintln!("[host] 托盘创建失败: {e}");
                                false
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("[host] 图标加载失败: {e}");
                        false
                    }
                }
            };
            let _ = icon;

            match Hotkeys::new() {
                Ok(hotkeys) => {
                    if let Ok(mut store) = HOTKEYS.0.lock() {
                        *store = Some(hotkeys);
                    }
                }
                Err(e) => eprintln!("[host] 快捷键管理器初始化失败: {e}"),
            }

            let settings = main_state::settings();
            gpui_main::apply_settings_side_effects(&host_for_loop, &settings);
            if let Err(e) = gpui_main::start(&host_for_loop) {
                eprintln!("[gpui-main] 启动失败: {e}");
            }

            crate::host::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let _ = crate::host::spawn_blocking(|| {
                    if let Err(e) = snipaste::prepare_capture_backend() {
                        eprintln!("[capture] DXGI 预热失败，将回退 GDI: {e}");
                    }
                })
                .await;
            });

            if let Ok(smoke) = std::env::var("MOMENTOCR_SMOKE_INSTANT") {
                let handle = host_for_loop.clone();
                crate::host::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(1200)).await;
                    eprintln!("[smoke] starting instant overlay ({smoke})");
                    match start_overlay_session(&handle, SnipasteMode::Instant) {
                        Ok(()) => eprintln!("[smoke] instant session started"),
                        Err(e) => eprintln!("[smoke] instant session failed: {e}"),
                    }
                });
            }

            let host_loop = host_for_loop.clone();
            cx.spawn(async move |cx| loop {
                smol::Timer::after(Duration::from_millis(50)).await;
                if single.poll_show() {
                    show_main_window(&host_loop);
                }
                let action = HOTKEYS
                    .0
                    .lock()
                    .ok()
                    .and_then(|store| store.as_ref().and_then(|h| h.poll_action()));
                if let Some(action) = action {
                    handle_hotkey_action(&host_loop, &action);
                }
                while let Some(event) = Tray::poll_event() {
                    if matches!(&event, TrayEvent::Menu(id) if id == "quit") {
                        exit_now(&host_loop);
                    }
                    handle_tray_event(&host_loop, event);
                }
                let _ = &cx;
            })
            .detach();
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn detects_upgrade_only_when_exe_is_newer() {
        let started = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        assert!(!is_newer(Some(started), Some(started)));
        assert!(is_newer(Some(started), Some(started + Duration::from_secs(1))));
        assert!(!is_newer(Some(started), None));
        assert!(!is_newer(None, Some(started)));
    }
}

#[cfg(test)]
mod file_drop_filter_tests {
    use super::filter_image_paths;

    #[test]
    fn filter_image_paths_keeps_only_existing_image_files() {
        let dir = std::env::temp_dir().join(format!("momentocr-drop-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("a.PNG");
        let jpg = dir.join("b.jpg");
        let txt = dir.join("c.txt");
        let dir_img = dir.join("folder.png");
        std::fs::write(&png, b"x").unwrap();
        std::fs::write(&jpg, b"x").unwrap();
        std::fs::write(&txt, b"x").unwrap();
        std::fs::create_dir_all(&dir_img).unwrap();
        let input = vec![
            png.to_string_lossy().to_string(),
            jpg.to_string_lossy().to_string(),
            txt.to_string_lossy().to_string(),
            dir_img.to_string_lossy().to_string(),
            dir.join("missing.png").to_string_lossy().to_string(),
        ];
        let out = filter_image_paths(input);
        assert_eq!(
            out,
            vec![
                png.to_string_lossy().to_string(),
                jpg.to_string_lossy().to_string()
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
