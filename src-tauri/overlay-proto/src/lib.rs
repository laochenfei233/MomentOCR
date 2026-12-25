use serde::{de::DeserializeOwned, Deserialize, Serialize};
use shared_memory::{Shmem, ShmemConf};
use std::io::{self, BufRead, Write};

pub type SessionId = u64;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Instant,
    Toolbar,
}

/// 一块显示器及其冻结帧的共享内存描述（几何为全局物理像素）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MonitorFrame {
    pub index: usize,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub shm_id: String,
    pub byte_len: usize,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MainToRenderer {
    Prepare {
        session_id: SessionId,
        mode: Mode,
        cursor_monitor: usize,
        monitors: Vec<MonitorFrame>,
    },
    Dismiss {
        session_id: SessionId,
    },
    /// 历史回放应答；frame 为图片尺寸与共享内存描述（原点由渲染器按光标屏定位）
    HistoryFrame {
        session_id: SessionId,
        request_id: u64,
        frame: Option<MonitorFrame>,
    },
    /// 动作执行失败：会话保留，渲染器提示后可重试
    ActionFailed {
        session_id: SessionId,
        message: String,
    },
    Shutdown,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RendererToMain {
    Ready {
        session_id: SessionId,
    },
    Activity {
        session_id: SessionId,
    },
    Action {
        session_id: SessionId,
        action: Action,
    },
    Error {
        session_id: Option<SessionId>,
        message: String,
    },
    History {
        session_id: SessionId,
        request_id: u64,
        delta: i32,
    },
}

/// 渲染器回传的 RGBA/BGRA 图像（共享内存）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SharedImage {
    pub shm_id: String,
    pub byte_len: usize,
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Cancel,
    Ocr {
        rect: Rect,
        /// 历史回放时裁自显示中历史图的未标注区域；实时帧为 None，由宿主裁会话帧
        composite: Option<SharedImage>,
    },
    Copy {
        rect: Rect,
        composite: SharedImage,
    },
    Save {
        rect: Rect,
        composite: SharedImage,
    },
    Pin {
        rect: Rect,
        composite: SharedImage,
    },
    LongScreenshot {
        rect: Rect,
    },
}


/// 贴图窗口 → 宿主
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PinToMain {
    Copy { path: String },
    Save { path: String },
    Position { x: i32, y: i32 },
    Closed { label: String },
}

/// 宿主 → 贴图窗口
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MainToPin {
    SetVisible { visible: bool },
    ReleaseThrough,
    Shutdown,
}


/// 长截图状态快照（宿主 → GPUI 辅助窗）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScrollState {
    pub active: bool,
    pub mode: String,
    pub auto_supported: bool,
    pub frames: u32,
    pub width: u32,
    pub height: u32,
    pub note: Option<String>,
    pub border_insets: [u32; 4],
    pub scale: f64,
    pub preview_version: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MainToScroll {
    State {
        state: ScrollState,
        preview_path: Option<String>,
    },
    HideHud {
        seq: u64,
    },
    ShowHud,
    Shutdown,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScrollToMain {
    Ready,
    HudBounds { x: i32, y: i32, width: u32, height: u32 },
    HudHidden { seq: u64 },
    ToggleAuto { enabled: bool },
    Finish { action: String },
    Cancel,
}


#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StartupSettings {
    #[serde(default)]
    pub auto_start: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LanguageSettings {
    #[serde(default = "default_translate_target")]
    pub translate_target: String,
    #[serde(default = "default_translate_layout")]
    pub translate_layout: String,
}

fn default_translate_target() -> String {
    "中文".to_string()
}
fn default_translate_layout() -> String {
    "下方".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct AfterRecognizeSettings {
    #[serde(default)]
    pub auto_copy: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StyleSettings {
    #[serde(default = "default_font_size")]
    pub font_size: String,
    #[serde(default = "default_font_style")]
    pub font_style: String,
    #[serde(default = "default_true")]
    pub first_line_indent: bool,
    #[serde(default = "default_align")]
    pub paragraph_align: String,
}

fn default_font_size() -> String {
    "小四".to_string()
}
fn default_font_style() -> String {
    "新罗马".to_string()
}
fn default_true() -> bool {
    true
}
fn default_align() -> String {
    "左对齐".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ConfigSettings {
    #[serde(default = "default_word_count")]
    pub word_count_mode: String,
}

fn default_word_count() -> String {
    "Word模式".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QuickActionSettings {
    #[serde(default = "default_close_action")]
    pub close_action: String,
    #[serde(default = "default_tray_click")]
    pub tray_click: String,
    #[serde(default = "default_dock_icon")]
    pub dock_icon: String,
}

fn default_close_action() -> String {
    "最小化到托盘".to_string()
}
fn default_tray_click() -> String {
    "显示窗口".to_string()
}
fn default_dock_icon() -> String {
    "驻留".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutSettings {
    #[serde(default = "default_shortcut_screenshot")]
    pub screenshot: String,
    #[serde(default = "default_shortcut_copy")]
    pub copy: String,
    #[serde(default = "default_shortcut_translate")]
    pub translate: String,
}

fn default_shortcut_screenshot() -> String {
    "CmdOrCtrl+Shift+S".to_string()
}
fn default_shortcut_copy() -> String {
    "CmdOrCtrl+Shift+C".to_string()
}
fn default_shortcut_translate() -> String {
    "CmdOrCtrl+Shift+T".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotSettings {
    #[serde(default = "default_true")]
    pub hide_main_window: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MainSettings {
    pub active_ocr_plugin: String,
    pub active_translation_plugin: String,
    #[serde(default)]
    pub plugin_settings: serde_json::Map<String, serde_json::Value>,
    pub startup: StartupSettings,
    pub language: LanguageSettings,
    pub after_recognize: AfterRecognizeSettings,
    pub style: StyleSettings,
    pub config: ConfigSettings,
    pub quick_action: QuickActionSettings,
    pub shortcuts: ShortcutSettings,
    pub screenshot: ScreenshotSettings,
    pub translate_split: f64,
}

impl Default for MainSettings {
    fn default() -> Self {
        Self {
            active_ocr_plugin: "rapid-ocr".to_string(),
            active_translation_plugin: "google-translate".to_string(),
            plugin_settings: serde_json::Map::new(),
            startup: StartupSettings { auto_start: false },
            language: LanguageSettings {
                translate_target: "中文".to_string(),
                translate_layout: "下方".to_string(),
            },
            after_recognize: AfterRecognizeSettings { auto_copy: false },
            style: StyleSettings {
                font_size: "小四".to_string(),
                font_style: "新罗马".to_string(),
                first_line_indent: true,
                paragraph_align: "左对齐".to_string(),
            },
            config: ConfigSettings {
                word_count_mode: "Word模式".to_string(),
            },
            quick_action: QuickActionSettings {
                close_action: "最小化到托盘".to_string(),
                tray_click: "显示窗口".to_string(),
                dock_icon: "驻留".to_string(),
            },
            shortcuts: ShortcutSettings {
                screenshot: "CmdOrCtrl+Shift+S".to_string(),
                copy: "CmdOrCtrl+Shift+C".to_string(),
                translate: "CmdOrCtrl+Shift+T".to_string(),
            },
            screenshot: ScreenshotSettings {
                hide_main_window: true,
            },
            translate_split: 42.0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    pub id: String,
    pub timestamp: i64,
    pub data: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginMeta {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub default_base_url: Option<String>,
    pub default_model: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LongResultInfo {
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub path: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ComponentStatusInfo {
    pub installed: bool,
    pub version: String,
    pub quant: String,
    pub disk_bytes: u64,
    pub download_mb: u64,
    pub disk_mb: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ComponentsStatus {
    pub runtime_installed: bool,
    pub runtime_bundled: bool,
    pub runtime_download_mb: u64,
    pub ocr: ComponentStatusInfo,
    pub indra: ComponentStatusInfo,
    pub translate: ComponentStatusInfo,
    pub translate_runtime_bundled: bool,
    pub runtime_bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Feedback {
    pub ok: bool,
    pub message: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MainSnapshot {
    pub settings: MainSettings,
    pub configured_keys: Vec<String>,
    pub history: Vec<HistoryEntry>,
    pub processing: bool,
    pub result_text: String,
    pub result_rev: u64,
    pub result_error: Option<String>,
    pub result_language: String,
    pub result_confidence: f64,
    pub translation: String,
    pub translation_feedback: Option<Feedback>,
    pub files: Vec<String>,
    pub update_phase: String,
    pub update_version: Option<String>,
    pub update_percent: i32,
    pub update_message: Option<String>,
    pub last_shot_path: Option<String>,
    pub long_result: Option<LongResultInfo>,
    pub ocr_plugins: Vec<PluginMeta>,
    pub translation_plugins: Vec<PluginMeta>,
    pub shortcut_issues: Vec<Feedback>,
    pub banner: Option<Feedback>,
    /// 需要用户处理的权限弹窗（例如 "screen_capture"），为 None 时不显示
    #[serde(default)]
    pub permission_prompt: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MainToApp {
    Snapshot { snapshot: MainSnapshot },
    HideForCapture { seq: u64 },
    SetSharing { readonly: bool },
    RestoreWindow,
    Shutdown,
    Components {
        status: Option<ComponentsStatus>,
        error: Option<String>,
    },
    ComponentProgress {
        stage: String,
        percent: u8,
        detail: String,
    },
    ComponentDone {
        component: String,
        ok: bool,
        message: String,
    },
    Models {
        plugin_id: String,
        models: Option<Vec<String>>,
        error: Option<String>,
    },
    Shortcut {
        action: String,
    },
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppToMain {
    Ready,
    HiddenAck { seq: u64 },
    SaveSettings { settings: MainSettings },
    RecognizeFile { index: usize },
    PickFiles,
    AddFiles { paths: Vec<String> },
    ClearFiles,
    RemoveFile { index: usize },
    ClearCache,
    Translate { text: String, target: String },
    CopyText { text: String },
    RestoreHistory { id: String },
    ClearHistory,
    CheckUpdate,
    InstallUpdate,
    DismissUpdate,
    StartScreenshot { mode: String },
    ShotAction { target: String, action: String },
    HideWindow,
    Quit,
    OpenPermissionSettings { kind: String },
    DismissPermission,
    RefreshComponents,
    InstallComponent { component: String, quant: Option<String> },
    RemoveComponent { component: String },
    ListModels { plugin_id: String, base_url: String, api_key: String, provider: String },
}

pub fn write_msg<T: Serialize>(out: &mut impl Write, msg: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(msg).map_err(io::Error::other)?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()
}

pub fn read_msg<T: DeserializeOwned>(input: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// 主进程持有所有权；渲染器按 os_id 打开同一映射后直接上传纹理。
pub struct FrameShm {
    shmem: Shmem,
    len: usize,
}

// SAFETY: 映射创建后只读访问；移动映射句柄不改变内存地址或生命周期
unsafe impl Send for FrameShm {}

impl FrameShm {
    pub fn create(data: &[u8]) -> Result<(Self, String), String> {
        let shmem = ShmemConf::new()
            .size(data.len().max(1))
            .create()
            .map_err(|e| format!("创建共享内存失败: {e}"))?;
        let id = shmem.get_os_id().to_owned();
        let frame = Self {
            len: data.len(),
            shmem,
        };
        // SAFETY: 刚创建的映射独占且长度不小于 data.len()
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), frame.shmem.as_ptr(), data.len());
        }
        Ok((frame, id))
    }

    pub fn open(id: &str, len: usize) -> Result<Self, String> {
        let shmem = ShmemConf::new()
            .os_id(id)
            .open()
            .map_err(|e| format!("打开共享内存失败: {e}"))?;
        if shmem.len() < len {
            return Err(format!("共享内存尺寸不足: {} < {len}", shmem.len()));
        }
        Ok(Self { shmem, len })
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: 映射由 shmem 持有，生命周期与 self 一致，len 已在 open/create 校验
        unsafe { std::slice::from_raw_parts(self.shmem.as_ptr(), self.len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_roundtrip() {
        let msg = RendererToMain::Action {
            session_id: 7,
            action: Action::Ocr {
                rect: Rect {
                    x: 1.0,
                    y: 2.0,
                    width: 30.0,
                    height: 40.0,
                },
                composite: None,
            },
        };
        let mut buf = Vec::new();
        write_msg(&mut buf, &msg).unwrap();
        let mut reader = buf.as_slice();
        let parsed: RendererToMain = read_msg(&mut reader).unwrap().unwrap();
        assert_eq!(parsed, msg);
        assert!(read_msg::<RendererToMain>(&mut reader).unwrap().is_none());
    }

    #[test]
    fn pin_and_scroll_messages_roundtrip() {
        let mut buf = Vec::new();
        write_msg(
            &mut buf,
            &PinToMain::Position { x: 10, y: -20 },
        )
        .unwrap();
        let mut reader = buf.as_slice();
        let parsed: PinToMain = read_msg(&mut reader).unwrap().unwrap();
        assert_eq!(parsed, PinToMain::Position { x: 10, y: -20 });

        let mut buf = Vec::new();
        write_msg(
            &mut buf,
            &ScrollToMain::HudHidden { seq: 42 },
        )
        .unwrap();
        let mut reader = buf.as_slice();
        let parsed: ScrollToMain = read_msg(&mut reader).unwrap().unwrap();
        assert_eq!(parsed, ScrollToMain::HudHidden { seq: 42 });

        let state = ScrollState {
            active: true,
            mode: "auto".to_string(),
            auto_supported: true,
            frames: 3,
            width: 100,
            height: 300,
            note: None,
            border_insets: [3, 0, 3, 0],
            scale: 2.0,
            preview_version: 5,
        };
        let msg = MainToScroll::State {
            state: state.clone(),
            preview_path: Some("/tmp/p.jpg".to_string()),
        };
        let mut buf = Vec::new();
        write_msg(&mut buf, &msg).unwrap();
        let mut reader = buf.as_slice();
        let parsed: MainToScroll = read_msg(&mut reader).unwrap().unwrap();
        assert_eq!(parsed, msg);
    }

    #[test]
    fn frame_shm_roundtrip() {
        let data: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let (owner, id) = FrameShm::create(&data).unwrap();
        let reader = FrameShm::open(&id, data.len()).unwrap();
        assert_eq!(reader.bytes(), data.as_slice());
        assert_eq!(owner.bytes(), data.as_slice());
        assert!(FrameShm::open(&id, data.len() + 1).is_err());
    }
    #[test]
    fn component_messages_roundtrip() {
        let status = ComponentsStatus {
            runtime_installed: true,
            runtime_bundled: true,
            runtime_download_mb: 67,
            ocr: ComponentStatusInfo {
                installed: true,
                version: "rapidocr 2.0".into(),
                quant: String::new(),
                disk_bytes: 1024,
                download_mb: 112,
                disk_mb: 271,
            },
            indra: ComponentStatusInfo {
                installed: false,
                version: String::new(),
                quant: String::new(),
                disk_bytes: 0,
                download_mb: 170,
                disk_mb: 400,
            },
            translate: ComponentStatusInfo {
                installed: false,
                version: String::new(),
                quant: String::new(),
                disk_bytes: 0,
                download_mb: 789,
                disk_mb: 789,
            },
            translate_runtime_bundled: true,
            runtime_bytes: 2048,
        };
        for msg in [
            MainToApp::Components {
                status: Some(status),
                error: None,
            },
            MainToApp::ComponentProgress {
                stage: "packages".into(),
                percent: 42,
                detail: "正在安装".into(),
            },
            MainToApp::ComponentDone {
                component: "ocr".into(),
                ok: true,
                message: "已安装".into(),
            },
            MainToApp::Models {
                plugin_id: "openai-vision".into(),
                models: Some(vec!["gpt-4o".into()]),
                error: None,
            },
        ] {
            let mut buf = Vec::new();
            write_msg(&mut buf, &msg).unwrap();
            let mut reader = buf.as_slice();
            let parsed: MainToApp = read_msg(&mut reader).unwrap().unwrap();
            assert_eq!(parsed, msg);
        }
        for msg in [
            AppToMain::RefreshComponents,
            AppToMain::InstallComponent {
                component: "translate".into(),
                quant: Some("standard".into()),
            },
            AppToMain::RemoveComponent {
                component: "indra".into(),
            },
            AppToMain::ListModels {
                plugin_id: "openai-vision".into(),
                base_url: "https://api.openai.com/v1".into(),
                api_key: String::new(),
                provider: "openai".into(),
            },
            AppToMain::AddFiles {
                paths: vec!["/tmp/a.png".into()],
            },
        ] {
            let mut buf = Vec::new();
            write_msg(&mut buf, &msg).unwrap();
            let mut reader = buf.as_slice();
            let parsed: AppToMain = read_msg(&mut reader).unwrap().unwrap();
            assert_eq!(parsed, msg);
        }
    }

}
