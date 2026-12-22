//! 纯 Rust 宿主上下文：替代 Tauri AppHandle 的路径、运行时与全局状态。
use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

static RUNTIME: once_cell::sync::OnceCell<tokio::runtime::Runtime> =
    once_cell::sync::OnceCell::new();

pub fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("moment-ocr")
            .build()
            .expect("create tokio runtime")
    })
}

pub fn spawn<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(fut)
}

pub fn spawn_blocking<F, R>(f: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    runtime().spawn_blocking(f)
}

pub struct AppState {
    pub close_to_tray: AtomicBool,
    pub show_on_tray_click: AtomicBool,
    pub quitting: AtomicBool,
    pub exe_mtime: Option<SystemTime>,
    pub allowed_image_paths: Mutex<HashSet<PathBuf>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            close_to_tray: AtomicBool::new(true),
            show_on_tray_click: AtomicBool::new(true),
            quitting: AtomicBool::new(false),
            exe_mtime: current_exe_mtime(),
            allowed_image_paths: Mutex::new(HashSet::new()),
        }
    }
}

pub fn current_exe_mtime() -> Option<SystemTime> {
    std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
}

struct HostInner {
    data_dir: PathBuf,
    local_data_dir: PathBuf,
    resource_dir: PathBuf,
    exe: PathBuf,
    state: AppState,
}

#[derive(Clone)]
pub struct Host {
    inner: Arc<HostInner>,
}

impl Host {
    pub fn new() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| format!("无法定位主程序路径: {e}"))?;
        let mut resource_dir = exe
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| "无法定位主程序目录".to_string())?;
        #[cfg(target_os = "macos")]
        if exe.parent().and_then(|p| p.file_name()).map(|n| n == "MacOS").unwrap_or(false) {
            if let Some(contents) = exe.parent().and_then(|p| p.parent()) {
                let res = contents.join("Resources");
                if res.is_dir() {
                    resource_dir = res;
                }
            }
        }
        let data_dir = dirs::data_dir()
            .ok_or_else(|| "无法定位应用数据目录".to_string())?
            .join("com.momentocr.app");
        let local_data_dir = dirs::data_local_dir()
            .ok_or_else(|| "无法定位应用本地数据目录".to_string())?
            .join("com.momentocr.app");
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&local_data_dir);
        let _ = runtime();
        Ok(Self {
            inner: Arc::new(HostInner {
                data_dir,
                local_data_dir,
                resource_dir,
                exe,
                state: AppState::default(),
            }),
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }

    pub fn local_data_dir(&self) -> &Path {
        &self.inner.local_data_dir
    }

    pub fn resource_dir(&self) -> &Path {
        &self.inner.resource_dir
    }

    pub fn exe(&self) -> &Path {
        &self.inner.exe
    }

    pub fn state(&self) -> &AppState {
        &self.inner.state
    }

    pub fn spawn<F>(&self, fut: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        spawn(fut)
    }

    pub fn spawn_blocking<F, R>(&self, f: F) -> tokio::task::JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        spawn_blocking(f)
    }

    /// 旧 WebView 事件通道已退役；保留签名避免调用点分叉。
    pub fn emit<S: serde::Serialize>(&self, _event: &str, _payload: S) -> Result<(), ()> {
        Ok(())
    }

    pub fn restart(&self) -> ! {
        let _ = std::process::Command::new(&self.inner.exe).spawn();
        std::process::exit(0);
    }

    pub fn exit(&self, code: i32) -> ! {
        std::process::exit(code);
    }

    pub fn cursor_position(&self) -> Result<(f64, f64), String> {
        cursor_position()
    }

    pub fn set_dock_hidden(&self, hidden: bool) {
        set_dock_hidden(hidden);
    }
}

pub fn cursor_position() -> Result<(f64, f64), String> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut p = POINT::default();
        unsafe {
            GetCursorPos(&mut p).map_err(|e| format!("获取鼠标位置失败: {e}"))?;
        }
        Ok((p.x as f64, p.y as f64))
    }
    #[cfg(target_os = "macos")]
    {
        #[repr(C)]
        struct CGPoint {
            x: f64,
            y: f64,
        }
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGEventCreate(source: *const std::ffi::c_void) -> *mut std::ffi::c_void;
            fn CGEventGetLocation(event: *mut std::ffi::c_void) -> CGPoint;
            fn CFRelease(cf: *mut std::ffi::c_void);
        }
        unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return Err("获取鼠标位置失败".to_string());
            }
            let p = CGEventGetLocation(event);
            CFRelease(event);
            Ok((p.x, p.y))
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Ok((0.0, 0.0))
    }
}

pub fn set_dock_hidden(hidden: bool) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        unsafe {
            let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
            if !app.is_null() {
                // NSApplicationActivationPolicyRegular = 0, Accessory = 1
                let policy: isize = if hidden { 1 } else { 0 };
                let _: () = msg_send![app, setActivationPolicy: policy];
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = hidden;
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

