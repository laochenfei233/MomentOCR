use crate::icons;
use crate::toolbar::{self, TextEdit};
use gpui::{
    canvas, div, point, prelude::*, px, rgb, rgba, size, App, Bounds, ClipboardItem, Context, Corners,
    TitlebarOptions, WindowDecorations,
    DispatchPhase, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, RenderImage, Rgba,
    ScrollDelta, ScrollEvent, UTF16Selection, Window, WindowBounds, WindowKind, WindowOptions,
};
use gpui_platform::application;
use overlay_proto::{
    read_msg, write_msg, AppToMain, ComponentStatusInfo, ComponentsStatus, MainSettings,
    MainSnapshot, MainToApp, PluginMeta,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufReader, BufWriter};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WIN_W: f32 = 670.0;
const WIN_H: f32 = 550.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Screenshot,
    File,
    Snipaste,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    General,
    Config,
    Screenshot,
    Api,
    Shortcuts,
    Update,
    About,
}

#[derive(Clone, PartialEq, Eq)]
enum Field {
    Editor,
    Shortcut(&'static str),
    Plugin { plugin: String, key: &'static str },
}

#[derive(Clone)]
enum Act {
    SetTab(Tab),
    SettingsBack,
    SettingsPage(SettingsPage),
    ToggleMenu,
    ToggleHistory,
    ToggleHistoryScrim,
    HistoryPage(i32),
    ClearHistory,
    RestoreHistory(String),
    CloseBanner,
    ClearFiles,
    ClearCache,
    CheckUpdate,
    InstallUpdate,
    DismissUpdate,
    Quit,
    HideWindow,
    CopyEditor,
    CopyTranslation,
    Translate,
    CycleOcr(i32),
    CycleTranslate(i32),
    CycleTarget(i32),
    PickFiles,
    RecognizeFile(usize),
    PreviewFile(usize),
    RemoveFile(usize),
    StartShot(&'static str),
    ShotAction(&'static str, &'static str),
    PreviewLong,
    SetLongZoom(bool),
    ToggleAutoStart,
    ToggleAutoCopy,
    ToggleFirstLineIndent,
    ToggleTranslateRight,
    ToggleHideMain,
    ToggleCharCount,
    ToggleCloseToTray,
    ToggleTrayShow,
    ToggleDockResident,
    CycleFontSize,
    CycleFontStyle,
    CycleAlign,
    OpenPermissionSettings(String),
    DismissPermission,
    RefreshComponents,
    InstallComponent(&'static str),
    RemoveComponent(&'static str),
    CycleTranslateQuant,
    FetchModels(String),
    CycleModel(String),
    ToggleManualModel(String),
    RecordShortcut(&'static str),
    ResetShortcut(&'static str),
    DisableShortcut(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnStyle {
    Primary,
    Action,
    Link,
    LinkDanger,
    Secondary,
    Accent,
    Ghost,
    Danger,
    Success,
    MenuItem,
    MenuDanger,
    SidebarActive,
    SidebarIdle,
    BannerAction,
    BannerDanger,
    BannerGhost,
    HistoryItem,
    MenuGlyph,
    BackLink,
    ListItem,
    Badge,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextTone {
    Normal,
    Muted,
    Gray2,
    Error,
    Ok,
    Blue,
    Orange,
    BannerBlue,
    BannerRed,
    White,
}

#[derive(Clone)]
enum WKind {
    Button { act: Act, style: BtnStyle, icon: Option<&'static str> },
    IconButton { act: Act, icon: &'static str, size: f32, active: bool },
    TextField(Field),
    ReadonlyText,
    Label,
    Panel {
        bg: Rgba,
        border: Option<(Rgba, f32)>,
        radius: f32,
    },
    Checkbox { act: Act, checked: bool },
    Select { act: Act },
    Dropzone { act: Act },
    Scrim(Act),
    Splitter { vertical: bool, dragging: bool, area: (f32, f32, f32, f32) },
    Logo { size: f32 },
    Spinner,
    FileItem { index: usize },
    Preview {
        image: std::sync::Arc<RenderImage>,
        disp_w: f32,
        disp_h: f32,
        off_x: f32,
        off_y: f32,
    },
}

#[derive(Clone)]
struct Widget {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    kind: WKind,
    label: String,
    value: String,
    active: bool,
    editing: bool,
    tone: TextTone,
    font_size: f32,
    bold: bool,
    center: bool,
}

struct EditState {
    field: Field,
    text: String,
    marked: Option<Range<usize>>,
}

#[derive(Clone)]
struct PreviewImage {
    image: std::sync::Arc<RenderImage>,
    width: u32,
    height: u32,
}

struct UiState {
    snapshot: Option<MainSnapshot>,
    tab: Tab,
    prev_tab: Tab,
    settings_page: SettingsPage,
    history_open: bool,
    history_page: usize,
    menu_open: bool,
    editor_text: String,
    seen_result_rev: u64,
    edit: Option<EditState>,
    dragging_split: bool,
    // Windows 下手动拖动窗口：(按下时光标屏坐标 x/y, 窗口原点 x/y)
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    window_drag: Option<(i32, i32, i32, i32)>,
    banner_seen: Option<String>,
    banner_dismissed: bool,
    components: Option<ComponentsStatus>,
    components_error: Option<String>,
    component_busy: Option<String>,
    component_progress: Option<(String, u8, String)>,
    component_msgs: HashMap<String, String>,
    models: HashMap<String, Vec<String>>,
    models_errors: HashMap<String, String>,
    models_loading: Option<String>,
    manual_model: HashMap<String, bool>,
    shortcut_recording: Option<String>,
    shortcut_capture_error: Option<String>,
    focused_file: Option<usize>,
    pending_file_click: Option<(usize, u64)>,
    writer: Mutex<BufWriter<std::io::Stdout>>,
    view: Option<Entity<MainView>>,
    win_w: f32,
    win_h: f32,
    settings_scroll: f32,
    settings_max_scroll: f32,
    split_area: Option<(f32, f32, f32, f32, bool)>,
    logo: Option<std::sync::Arc<RenderImage>>,
    native_window: Option<NativeWindow>,
    long_preview: Option<PreviewImage>,
    long_preview_path: String,
    long_actual: bool,
    long_scroll: (f32, f32),
    dpi: f32,
    long_view_box: Cell<(f32, f32, f32, f32)>,
    long_view_content: Cell<(f32, f32, f32, f32)>,
}

fn load_preview_image(path: &str) -> Option<PreviewImage> {
    let bytes = std::fs::read(path).ok()?;
    let rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let mut raw = rgba.into_raw();
    for px in raw.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let buf = image::RgbaImage::from_raw(w, h, raw)?;
    let image = std::sync::Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
        image::Frame::new(buf),
    ])));
    Some(PreviewImage { image, width: w, height: h })
}

impl UiState {
    fn send(&self, msg: &AppToMain) {
        if let Ok(mut w) = self.writer.lock() {
            let _ = write_msg(&mut *w, msg);
        }
    }

    fn apply_snapshot(&mut self, snap: MainSnapshot) {
        if snap.result_rev != self.seen_result_rev {
            self.seen_result_rev = snap.result_rev;
            self.editor_text = snap.result_text.clone();
        }
        let banner_key = snap.banner.as_ref().map(|b| format!("{}|{}", b.ok, b.message));
        if banner_key != self.banner_seen {
            self.banner_seen = banner_key;
            self.banner_dismissed = false;
        }
        let pages = snap.history.len().div_ceil(6).max(1);
        if self.history_page >= pages {
            self.history_page = pages - 1;
        }
        let next_long_path = snap
            .long_result
            .as_ref()
            .map(|r| r.path.clone())
            .unwrap_or_default();
        if next_long_path != self.long_preview_path {
            self.long_preview_path = next_long_path;
            self.long_preview = if self.long_preview_path.is_empty() {
                None
            } else {
                load_preview_image(&self.long_preview_path)
            };
            self.long_scroll = (0.0, 0.0);
        }
        self.snapshot = Some(snap);
    }

    fn save_settings_now(&self) {
        if let Some(snap) = &self.snapshot {
            self.send(&AppToMain::SaveSettings {
                settings: snap.settings.clone(),
            });
        }
    }
}

fn notify(shared: &Rc<RefCell<UiState>>, cx: &mut App) {
    let view = shared.borrow().view.clone();
    if let Some(view) = view {
        view.update(cx, |_, cx| cx.notify());
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn plugin_field_value(snap: &MainSnapshot, plugin: &str, key: &str) -> String {
    if key == "apiKey" {
        // 快照里密钥已脱敏为空串，用已配置标记提示占位
        return String::new();
    }
    snap.settings
        .plugin_settings
        .get(plugin)
        .and_then(|v| v.get(key))
        .map(|v| match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn active_ocr_meta<'a>(snap: &'a MainSnapshot) -> Option<&'a PluginMeta> {
    snap.ocr_plugins
        .iter()
        .find(|p| p.id == snap.settings.active_ocr_plugin)
}
fn active_translate_meta<'a>(snap: &'a MainSnapshot) -> Option<&'a PluginMeta> {
    snap.translation_plugins
        .iter()
        .find(|p| p.id == snap.settings.active_translation_plugin)
}

fn cycle_index(len: usize, cur: usize, delta: i32) -> usize {
    if len == 0 {
        return 0;
    }
    let len_i = len as i32;
    (((cur as i32 + delta) % len_i) + len_i) as usize % len
}

struct Builder<'a> {
    ui: &'a UiState,
    widgets: Vec<Widget>,
}

impl<'a> Builder<'a> {
    fn new(ui: &'a UiState) -> Self {
        Self { ui, widgets: Vec::new() }
    }
    fn push(&mut self, x: f32, y: f32, w: f32, h: f32, kind: WKind) -> &mut Widget {
        self.widgets.push(Widget {
            x, y, w, h,
            kind,
            label: String::new(),
            value: String::new(),
            active: false,
            editing: false,
            tone: TextTone::Normal,
            font_size: 13.0,
            bold: false,
            center: false,
        });
        self.widgets.last_mut().unwrap()
    }
    fn label(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, size: f32, tone: TextTone, bold: bool) {
        let wgt = self.push(x, y, w, h, WKind::Label);
        wgt.label = text.to_string();
        wgt.font_size = size;
        wgt.tone = tone;
        wgt.bold = bold;
    }
    fn label_c(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, size: f32, tone: TextTone, bold: bool) {
        self.label(x, y, w, h, text, size, tone, bold);
        self.widgets.last_mut().unwrap().center = true;
    }
    fn panel(&mut self, x: f32, y: f32, w: f32, h: f32, bg: Rgba, radius: f32, border: Option<(Rgba, f32)>) {
        self.push(x, y, w, h, WKind::Panel { bg, border, radius });
    }
    fn button(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, act: Act, style: BtnStyle) {
        let wgt = self.push(x, y, w, h, WKind::Button { act, style, icon: None });
        wgt.label = text.to_string();
    }
    fn button_icon(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, icon: Option<&'static str>, act: Act, style: BtnStyle) {
        let wgt = self.push(x, y, w, h, WKind::Button { act, style, icon });
        wgt.label = text.to_string();
    }
    fn icon_button(&mut self, x: f32, y: f32, w: f32, h: f32, icon: &'static str, size: f32, act: Act, active: bool) {
        self.push(x, y, w, h, WKind::IconButton { act, icon, size, active });
    }
    fn field(&mut self, x: f32, y: f32, w: f32, h: f32, field: Field, value: String, placeholder: &str) {
        let editing = self.ui.edit.as_ref().map(|e| e.field == field).unwrap_or(false);
        let edit_text = if editing {
            self.ui.edit.as_ref().map(|e| format!("{}│", e.text))
        } else {
            None
        };
        let is_placeholder = value.is_empty();
        let wgt = self.push(x, y, w, h, WKind::TextField(field));
        wgt.value = if let Some(t) = edit_text {
            t
        } else if is_placeholder {
            placeholder.to_string()
        } else {
            value
        };
        wgt.active = is_placeholder;
        wgt.editing = editing;
    }
    fn readonly(&mut self, x: f32, y: f32, w: f32, h: f32, text: String, placeholder: bool) {
        let wgt = self.push(x, y, w, h, WKind::ReadonlyText);
        wgt.value = text;
        wgt.active = placeholder;
    }
    fn checkbox(&mut self, x: f32, y: f32, w: f32, label: &str, act: Act, checked: bool) {
        let wgt = self.push(x, y, w, 28.0, WKind::Checkbox { act, checked });
        wgt.label = label.to_string();
    }
    fn select(&mut self, x: f32, y: f32, w: f32, h: f32, value: &str, act: Act) {
        let wgt = self.push(x, y, w, h, WKind::Select { act });
        wgt.value = value.to_string();
    }
    fn dropzone(&mut self, x: f32, y: f32, w: f32, h: f32, act: Act) {
        self.push(x, y, w, h, WKind::Dropzone { act });
    }
    fn file_item(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, index: usize) {
        let focused = self.ui.focused_file == Some(index);
        let wgt = self.push(x, y, w, h, WKind::FileItem { index });
        wgt.label = text.to_string();
        wgt.active = focused;
    }
}

fn fmt_timestamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", sod / 3600, (sod % 3600) / 60)
}

fn build_update_banner(b: &mut Builder, snap: &MainSnapshot, y: f32, win_w: f32) -> f32 {
    if snap.update_phase == "idle" {
        return 0.0;
    }
    let is_err = snap.update_phase == "error";
    let h = 38.0;
    if is_err {
        b.panel(0.0, y, win_w, h, rgba(0xFFF1F0FF), 0.0, None);
        b.panel(0.0, y + h - 1.0, win_w, 1.0, rgba(0xF5C2BEFF), 0.0, None);
    } else {
        b.panel(0.0, y, win_w, h, rgba(0xF2F7FFFF), 0.0, None);
        b.panel(0.0, y + h - 1.0, win_w, 1.0, rgba(0xD6E4FFFF), 0.0, None);
    }
    let text = match snap.update_phase.as_str() {
        "checking" => "正在检查更新…".to_string(),
        "available" => format!("发现新版本 v{}", snap.update_version.clone().unwrap_or_default()),
        "downloading" => format!(
            "正在下载 v{}…{}",
            snap.update_version.clone().unwrap_or_default(),
            if snap.update_percent >= 0 { format!(" {}%", snap.update_percent) } else { String::new() }
        ),
        "installing" => snap.update_message.clone().unwrap_or_else(|| "正在安装，应用即将重启…".to_string()),
        "done" => snap.update_message.clone().unwrap_or_else(|| "已是最新版本".to_string()),
        "error" => snap.update_message.clone().unwrap_or_else(|| "检查更新失败".to_string()),
        _ => String::new(),
    };
    let busy = matches!(snap.update_phase.as_str(), "checking" | "downloading" | "installing");
    let tone = if is_err { TextTone::BannerRed } else { TextTone::BannerBlue };
    let mut cursor = win_w - 12.0;
    if !busy {
        b.button(cursor - 24.0, y + 7.0, 24.0, 24.0, "✕", Act::DismissUpdate, BtnStyle::BannerGhost);
        cursor -= 30.0;
    }
    if snap.update_phase == "available" {
        b.button(cursor - 84.0, y + 7.0, 84.0, 24.0, "下载并安装", Act::InstallUpdate, BtnStyle::BannerAction);
        cursor -= 90.0;
    } else if snap.update_phase == "error" {
        b.button(cursor - 52.0, y + 7.0, 52.0, 24.0, "重试", Act::CheckUpdate, BtnStyle::BannerDanger);
        cursor -= 58.0;
    } else if snap.update_phase == "downloading" {
        let track_x = cursor - 120.0;
        let track_y = y + 17.0;
        b.panel(track_x, track_y, 120.0, 4.0, rgba(0x0B57D02E), 2.0, None);
        let pct = if snap.update_percent >= 0 { snap.update_percent.min(100) as f32 / 100.0 } else { 0.35 };
        b.panel(track_x, track_y, (120.0 * pct).max(2.0), 4.0, rgb(0x0B57D0), 2.0, None);
        cursor -= 126.0;
    }
    b.label(12.0, y + 10.0, (cursor - 20.0).max(60.0), 20.0, &text, 12.0, tone, false);
    h
}

fn build_shortcut_banner(b: &mut Builder, snap: &MainSnapshot, y: f32, win_w: f32) -> f32 {
    if snap.shortcut_issues.is_empty() {
        return 0.0;
    }
    let msg = snap.shortcut_issues.iter().map(|i| i.message.as_str()).collect::<Vec<_>>().join("；");
    let h = 32.0;
    b.panel(0.0, y, win_w, h, rgba(0xFF950014), 0.0, None);
    b.panel(0.0, y + h - 1.0, win_w, 1.0, rgba(0xFF950040), 0.0, None);
    b.label(16.0, y + 8.0, win_w - 92.0, 18.0, &format!("⚠ {msg}"), 12.0, TextTone::Orange, false);
    b.button(win_w - 68.0, y + 5.0, 56.0, 22.0, "去设置", Act::SetTab(Tab::Settings), BtnStyle::Link);
    h
}

fn build_host_banner(b: &mut Builder, ui: &UiState, snap: &MainSnapshot, y: f32, win_w: f32) -> f32 {
    let Some(banner) = &snap.banner else { return 0.0; };
    if ui.banner_dismissed {
        return 0.0;
    }
    let h = 30.0;
    if banner.ok {
        b.panel(0.0, y, win_w, h, rgba(0x34C75914), 0.0, None);
    } else {
        b.panel(0.0, y, win_w, h, rgba(0xFF3B3014), 0.0, None);
    }
    b.label(12.0, y + 7.0, win_w - 50.0, 18.0, &banner.message, 12.0,
        if banner.ok { TextTone::Ok } else { TextTone::Error }, false);
    b.button(win_w - 36.0, y + 4.0, 24.0, 22.0, "✕", Act::CloseBanner, BtnStyle::BannerGhost);
    h
}

fn build_work(b: &mut Builder, ui: &UiState, snap: &MainSnapshot, content_y: f32, content_bottom: f32) {
    let win_w = ui.win_w;
    let mut result_rect = (0.0f32, content_y, win_w, (content_bottom - content_y).max(60.0));
    match ui.tab {
        Tab::Screenshot => {
            b.panel(0.0, content_y, win_w, 64.0, rgb(0xFFFFFF), 0.0, None);
            b.panel(0.0, content_y + 63.0, win_w, 1.0, rgb(0xE5E5EA), 0.0, None);
            b.button(12.0, content_y + 12.0, win_w - 24.0, 40.0, "截图", Act::StartShot("instant"), BtnStyle::Primary);
            result_rect = (0.0, content_y + 64.0, win_w, (content_bottom - content_y - 64.0).max(60.0));
        }
        Tab::File => {
            let sidebar_w = 220.0f32;
            b.panel(0.0, content_y, sidebar_w, content_bottom - content_y, rgb(0xFFFFFF), 0.0, None);
            b.panel(sidebar_w - 1.0, content_y, 1.0, content_bottom - content_y, rgb(0xE5E5EA), 0.0, None);
            b.dropzone(12.0, content_y + 12.0, sidebar_w - 24.0, 112.0, Act::PickFiles);
            if snap.files.is_empty() {
                result_rect = (sidebar_w, content_y, win_w - sidebar_w, (content_bottom - content_y).max(60.0));
            } else {
                let list_y = content_y + 138.0;
                b.label(12.0, list_y, 100.0, 16.0, &format!("文件 ({})", snap.files.len()), 10.0, TextTone::Gray2, false);
                b.button(sidebar_w - 52.0, list_y - 2.0, 40.0, 18.0, "清空", Act::ClearFiles, BtnStyle::LinkDanger);
                let mut y = list_y + 20.0;
                for (i, path) in snap.files.iter().take(4).enumerate() {
                    let name = std::path::Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path);
                    b.file_item(12.0, y, sidebar_w - 52.0, 28.0, &truncate(name, 20), i);
                    b.button(sidebar_w - 38.0, y, 26.0, 28.0, "×", Act::RemoveFile(i), BtnStyle::LinkDanger);
                    y += 30.0;
                }
                result_rect = (sidebar_w, content_y, win_w - sidebar_w, (content_bottom - content_y).max(60.0));
            }
        }
        Tab::Snipaste => {
            b.panel(0.0, content_y, win_w, 64.0, rgb(0xFFFFFF), 0.0, None);
            b.panel(0.0, content_y + 63.0, win_w, 1.0, rgb(0xE5E5EA), 0.0, None);
            b.button(12.0, content_y + 12.0, 160.0, 40.0, "开始截图", Act::StartShot("toolbar"), BtnStyle::Primary);
            b.label(184.0, content_y + 16.0, win_w - 196.0, 36.0, "框选区域后在工具栏选择：标注 / 贴图 / 识别，或点「长截图」开始滚动拼接", 11.0, TextTone::Muted, false);
            let mut y = content_y + 64.0;
            if snap.last_shot_path.is_some() || snap.long_result.is_some() {
                let has_shot = snap.last_shot_path.is_some();
                let has_long = snap.long_result.is_some();
                let show_long_preview = has_long && ui.long_preview.is_some();
                let long_pv_h = if has_shot { 120.0 } else { 210.0 };
                let shot_block = if has_shot { 20.0 + 8.0 + 70.0 + 10.0 } else { 0.0 };
                let long_block = if has_long {
                    22.0 + 8.0 + if show_long_preview { long_pv_h + 10.0 } else { 0.0 }
                } else {
                    0.0
                };
                let section_h = 12.0 + shot_block + long_block + 8.0;
                b.panel(0.0, y, win_w, section_h, rgb(0xFFFFFF), 0.0, None);
                b.panel(0.0, y + section_h - 1.0, win_w, 1.0, rgb(0xE5E5EA), 0.0, None);
                let mut sy = y + 12.0;
                if has_shot {
                    b.label(12.0, sy + 2.0, 60.0, 18.0, "最近截图", 12.0, TextTone::Muted, true);
                    let mut ax = 76.0;
                    for (label, action) in [("保存", "save"), ("复制", "copy"), ("贴图", "pin"), ("识别", "ocr")] {
                        b.button(ax, sy, 46.0, 22.0, label, Act::ShotAction("last", action), BtnStyle::Action);
                        ax += 52.0;
                    }
                    sy += 28.0;
                    b.panel(12.0, sy, win_w - 24.0, 70.0, rgba(0xF2F2F7FF), 8.0, Some((rgb(0xE5E5EA), 1.0)));
                    let name = snap.last_shot_path.as_ref().and_then(|p| std::path::Path::new(p).file_name()).and_then(|s| s.to_str()).unwrap_or("最近截图");
                    b.label_c(12.0, sy + 26.0, win_w - 24.0, 18.0, name, 11.0, TextTone::Gray2, false);
                    sy += 80.0;
                }
                if has_long {
                    b.label(12.0, sy + 2.0, 74.0, 18.0, "最近长截图", 12.0, TextTone::Muted, true);
                    let dims = snap.long_result.as_ref().map(|r| format!("{} × {} px · {} 帧", r.width, r.height, r.frames)).unwrap_or_default();
                    b.label(88.0, sy + 3.0, 160.0, 16.0, &dims, 11.0, TextTone::Muted, false);
                    let fit_style = if ui.long_actual { BtnStyle::Action } else { BtnStyle::Accent };
                    let actual_style = if ui.long_actual { BtnStyle::Accent } else { BtnStyle::Action };
                    b.button(252.0, sy + 1.0, 40.0, 20.0, "适应", Act::SetLongZoom(false), fit_style);
                    b.button(294.0, sy + 1.0, 42.0, 20.0, "100%", Act::SetLongZoom(true), actual_style);
                    let mut ax = win_w - 12.0 - 6.0 * 50.0 + 4.0;
                    b.button(ax, sy, 46.0, 22.0, "查看", Act::PreviewLong, BtnStyle::Action);
                    ax += 50.0;
                    for (label, action) in [("保存", "save"), ("复制", "copy"), ("贴图", "pin"), ("识别", "ocr"), ("清除", "clear")] {
                        b.button(ax, sy, 46.0, 22.0, label, Act::ShotAction("long", action), BtnStyle::Action);
                        ax += 50.0;
                    }
                    if show_long_preview {
                        if let Some(p) = &ui.long_preview {
                            let box_x = 12.0;
                            let box_y = sy + 30.0;
                            let box_w = win_w - 24.0;
                            let box_h = long_pv_h;
                            let pad = 8.0;
                            let inner_w = (box_w - pad * 2.0).max(1.0);
                            let inner_h = (box_h - pad * 2.0).max(1.0);
                            let dpi = ui.dpi.max(0.5);
                            let (disp_w, disp_h) = if ui.long_actual {
                                (p.width as f32 / dpi, p.height as f32 / dpi)
                            } else {
                                let w = inner_w;
                                (w, p.height as f32 * w / p.width as f32)
                            };
                            let max_x = (disp_w - inner_w).max(0.0);
                            let max_y = (disp_h - inner_h).max(0.0);
                            let sx = ui.long_scroll.0.clamp(0.0, max_x);
                            let syo = ui.long_scroll.1.clamp(0.0, max_y);
                            let off_x = pad + if disp_w <= inner_w { (inner_w - disp_w) / 2.0 } else { -sx };
                            let off_y = pad - syo;
                            ui.long_view_box.set((box_x, box_y, box_w, box_h));
                            ui.long_view_content.set((disp_w, disp_h, inner_w, inner_h));
                            b.push(
                                box_x,
                                box_y,
                                box_w,
                                box_h,
                                WKind::Preview {
                                    image: p.image.clone(),
                                    disp_w,
                                    disp_h,
                                    off_x,
                                    off_y,
                                },
                            );
                        }
                    } else {
                        ui.long_view_box.set((0.0, 0.0, 0.0, 0.0));
                    }
                } else {
                    ui.long_view_box.set((0.0, 0.0, 0.0, 0.0));
                }
                y += section_h;
            } else {
                ui.long_view_box.set((0.0, 0.0, 0.0, 0.0));
            }
            result_rect = (0.0, y, win_w, (content_bottom - y).max(60.0));
        }
        Tab::Settings => {}
    }
    build_result(b, ui, snap, result_rect.0, result_rect.1, result_rect.2, result_rect.3);
}

fn build_result(b: &mut Builder, ui: &UiState, snap: &MainSnapshot, x: f32, y: f32, w: f32, h: f32) {
    b.panel(x, y, w, h, rgb(0xFFFFFF), 0.0, None);
    let mut ry = y;
    let mut rh = h;
    if let Some(fb) = &snap.translation_feedback {
        let bh = 32.0;
        if fb.ok {
            b.panel(x, ry, w, bh, rgba(0x34C75914), 0.0, None);
        } else {
            b.panel(x, ry, w, bh, rgba(0xFF3B3014), 0.0, None);
        }
        b.label(x + 16.0, ry + 8.0, w - 32.0, 18.0, &format!("{} {}", if fb.ok { "✓" } else { "⚠" }, fb.message), 12.0,
            if fb.ok { TextTone::Ok } else { TextTone::Error }, false);
        ry += bh;
        rh -= bh;
    }
    if snap.processing {
        b.push(x, y + (rh / 2.0 - 14.0).max(0.0), w, 28.0, WKind::Spinner);
        return;
    }
    let has_result = !snap.result_text.is_empty() || snap.result_error.is_some();
    if !has_result {
        let logo_sz = 64.0f32;
        b.push(x + w / 2.0 - logo_sz / 2.0, y + rh / 2.0 - 52.0, logo_sz, logo_sz, WKind::Logo { size: logo_sz });
        b.label_c(x, y + rh / 2.0 + 22.0, w, 20.0, "截图后显示识别结果", 13.0, TextTone::Gray2, false);
        return;
    }
    // 头部
    b.label(x + 16.0, ry + 9.0, 80.0, 20.0, "识别结果", 13.0, TextTone::Normal, true);
    if !snap.result_language.is_empty() {
        let lang = truncate(&snap.result_language, 8);
        let bw = (lang.chars().count() as f32 * 6.5 + 12.0).max(28.0);
        b.panel(x + 88.0, ry + 9.0, bw, 18.0, rgb(0xF2F2F7), 6.0, None);
        b.label_c(x + 88.0, ry + 11.0, bw, 14.0, &lang, 10.0, TextTone::Muted, false);
    }
    if snap.result_confidence > 0.0 {
        b.label(x + 150.0, ry + 11.0, 60.0, 14.0, &format!("{:.0}%", snap.result_confidence * 100.0), 10.0, TextTone::Gray2, false);
    }
    b.button(x + w - 60.0, ry + 6.0, 44.0, 24.0, "复制", Act::CopyEditor, BtnStyle::Link);
    b.panel(x, ry + 36.0, w, 1.0, rgb(0xE5E5EA), 0.0, None);
    ry += 37.0;
    rh -= 37.0;
    if let Some(err) = &snap.result_error {
        let eh = 34.0;
        b.panel(x, y + h - eh, w, eh, rgba(0xFF3B3014), 0.0, None);
        b.panel(x, y + h - eh, w, 1.0, rgba(0xFF3B3033), 0.0, None);
        b.label(x + 16.0, y + h - eh + 8.0, w - 32.0, 18.0, &format!("⚠ {err}"), 12.0, TextTone::Error, false);
        rh -= eh;
    }
    if rh < 40.0 || w < 80.0 {
        return;
    }
    let show_translation = !snap.translation.is_empty();
    let is_right = show_translation && snap.settings.language.translate_layout == "右侧";
    let split = (snap.settings.translate_split / 100.0).clamp(0.15, 0.80) as f32;
    let editor_value = ui.editor_text.clone();
    let editor_field = |b: &mut Builder, ex: f32, ey: f32, ew: f32, eh: f32| {
        b.field(ex, ey, ew, eh, Field::Editor, editor_value.clone(), "识别结果将显示在这里...");
    };
    if !show_translation {
        editor_field(b, x + 20.0, ry + 16.0, w - 40.0, rh - 32.0);
        return;
    }
    if is_right {
        let trans_w = ((w - 6.0) * split).max(70.0);
        let editor_w = (w - 6.0 - trans_w).max(70.0);
        editor_field(b, x + 20.0, ry + 16.0, editor_w - 40.0, rh - 32.0);
        b.push(x + editor_w, ry, 6.0, rh, WKind::Splitter { vertical: true, dragging: ui.dragging_split, area: (x, ry, w, rh) });
        b.panel(x + editor_w + 6.0, ry, trans_w, rh, rgb(0xFAFAFA), 0.0, None);
        build_translation_panel(b, snap, x + editor_w + 6.0, ry, trans_w, rh);
    } else {
        let trans_h = ((rh - 6.0) * split).max(60.0);
        let editor_h = (rh - 6.0 - trans_h).max(60.0);
        editor_field(b, x + 20.0, ry + 16.0, w - 40.0, editor_h - 32.0);
        b.push(x, ry + editor_h, w, 6.0, WKind::Splitter { vertical: false, dragging: ui.dragging_split, area: (x, ry, w, rh) });
        b.panel(x, ry + editor_h + 6.0, w, trans_h, rgb(0xFAFAFA), 0.0, None);
        build_translation_panel(b, snap, x, ry + editor_h + 6.0, w, trans_h);
    }
}

fn build_translation_panel(b: &mut Builder, snap: &MainSnapshot, tx: f32, ty: f32, tw: f32, th: f32) {
    b.label(tx + 16.0, ty + 9.0, 60.0, 20.0, "翻译结果", 13.0, TextTone::Normal, true);
    let target = snap.settings.language.translate_target.clone();
    let badge_w = (target.chars().count() as f32 * 10.0 + 26.0).max(52.0);
    b.button(tx + 84.0, ty + 6.0, badge_w, 22.0, &format!("→ {target}"), Act::CycleTarget(1), BtnStyle::Badge);
    b.button(tx + tw - 60.0, ty + 6.0, 44.0, 24.0, "复制", Act::CopyTranslation, BtnStyle::Link);
    b.panel(tx, ty + 32.0, tw, 1.0, rgb(0xE5E5EA), 0.0, None);
    let text = snap.translation.clone();
    if text.is_empty() {
        b.readonly(tx + 16.0, ty + 42.0, (tw - 32.0).max(20.0), (th - 50.0).max(16.0), "点击顶部「翻译」按钮生成译文".to_string(), true);
    } else {
        b.readonly(tx + 16.0, ty + 42.0, (tw - 32.0).max(20.0), (th - 50.0).max(16.0), text, false);
    }
}

fn build_widgets(ui: &UiState) -> Vec<Widget> {
    let mut b = Builder::new(ui);
    let Some(snap) = &ui.snapshot else {
        b.label_c(0.0, ui.win_h / 2.0 - 10.0, ui.win_w, 24.0, "正在加载…", 13.0, TextTone::Muted, false);
        return b.widgets;
    };
    let win_w = ui.win_w;
    let win_h = ui.win_h;
    if ui.tab == Tab::Settings {
        build_settings(&mut b, ui, snap);
    } else {
        // 顶栏
        b.panel(0.0, 0.0, win_w, 40.0, rgba(0xFFFFFFF5), 0.0, None);
        b.panel(0.0, 39.5, win_w, 1.0, rgb(0xE5E5EA), 0.0, None);
        for (tab, icon, x) in [
            (Tab::Screenshot, "camera", 12.0),
            (Tab::File, "folder", 48.0),
            (Tab::Snipaste, "image", 84.0),
        ] {
            b.icon_button(x, 6.0, 36.0, 28.0, icon, 16.0, Act::SetTab(tab), ui.tab == tab);
        }
        let menu_x = win_w - 12.0 - 28.0;
        b.button(menu_x, 8.0, 28.0, 24.0, "☰", Act::ToggleMenu, BtnStyle::MenuGlyph);
        b.icon_button(menu_x - 40.0, 6.0, 36.0, 28.0, "translate", 16.0, Act::Translate, false);

        let mut y = 40.0;
        y += build_update_banner(&mut b, snap, y, win_w);
        y += build_shortcut_banner(&mut b, snap, y, win_w);
        y += build_host_banner(&mut b, ui, snap, y, win_w);
        let footer_h = 26.0;
        let content_bottom = win_h - footer_h;
        build_work(&mut b, ui, snap, y, content_bottom);
        // 底栏
        b.panel(0.0, content_bottom, win_w, footer_h, rgba(0xFFFFFFF5), 0.0, None);
        b.panel(0.0, content_bottom, win_w, 1.0, rgb(0xE5E5EA), 0.0, None);
        let count = if snap.settings.config.word_count_mode == "字符模式" {
            ui.editor_text.chars().count()
        } else {
            ui.editor_text.split_whitespace().count()
        };
        b.label(12.0, content_bottom + 5.0, 200.0, 16.0, &format!("字数：{count}"), 12.0, TextTone::Muted, false);
        b.icon_button(win_w - 32.0, content_bottom + 4.0, 20.0, 18.0, "settings", 12.0, Act::SetTab(Tab::Settings), false);
        b.icon_button(win_w - 56.0, content_bottom + 4.0, 20.0, 18.0, "copy", 12.0, Act::CopyEditor, false);
    }

    // 下拉菜单
    if ui.menu_open {
        let mw = 160.0f32;
        let mx = win_w - 12.0 - mw;
        let my = 40.0;
        let mh = 152.0;
        b.panel(mx, my, mw, mh, rgba(0xFFFFFFF5), 12.0, Some((rgb(0xE5E5EA), 1.0)));
        b.button(mx, my + 4.0, mw, 32.0, "设置", Act::SetTab(Tab::Settings), BtnStyle::MenuItem);
        b.button(mx, my + 36.0, mw, 32.0, &format!("历史记录 ({})", snap.history.len()), Act::ToggleHistory, BtnStyle::MenuItem);
        b.button(mx, my + 68.0, mw, 32.0, "检查更新", Act::CheckUpdate, BtnStyle::MenuItem);
        b.panel(mx + 8.0, my + 104.0, mw - 16.0, 1.0, rgba(0x00000014), 0.0, None);
        b.button(mx, my + 110.0, mw, 32.0, "退出", Act::Quit, BtnStyle::MenuDanger);
    }
    // 历史记录弹窗
    if ui.history_open {
        let cw = 400.0f32.min(win_w - 40.0);
        let ch = 460.0f32.min(win_h - 40.0);
        let cx = (win_w - cw) / 2.0;
        let cy = (win_h - ch) / 2.0;
        b.push(0.0, 0.0, win_w, win_h, WKind::Scrim(Act::ToggleHistoryScrim));
        b.panel(cx, cy, cw, ch, rgb(0xFFFFFF), 12.0, Some((rgb(0xE5E5EA), 1.0)));
        b.label(cx + 16.0, cy + 12.0, 200.0, 22.0, "历史记录", 15.0, TextTone::Normal, true);
        b.button(cx + cw - 92.0, cy + 10.0, 36.0, 24.0, "清空", Act::ClearHistory, BtnStyle::LinkDanger);
        b.button(cx + cw - 50.0, cy + 10.0, 36.0, 24.0, "关闭", Act::ToggleHistory, BtnStyle::BannerGhost);
        b.panel(cx, cy + 44.0, cw, 1.0, rgb(0xE5E5EA), 0.0, None);
        if snap.history.is_empty() {
            b.label_c(cx, cy + 120.0, cw, 24.0, "暂无历史记录", 13.0, TextTone::Gray2, false);
        } else {
            let page = ui.history_page.min(snap.history.len().saturating_sub(1) / 6);
            let start = page * 6;
            let row_h = 54.0;
            let list_top = cy + 45.0;
            let pager_h = if snap.history.len() > 6 { 38.0 } else { 0.0 };
            let max_rows = (((ch - 45.0 - pager_h) / row_h).floor() as usize).max(1);
            for (i, entry) in snap.history.iter().skip(start).take(max_rows.min(6)).enumerate() {
                let ry = list_top + i as f32 * row_h;
                b.label(cx + 16.0, ry + 8.0, 220.0, 16.0, &fmt_timestamp(entry.timestamp), 11.0, TextTone::Gray2, false);
                b.label(cx + cw - 62.0, ry + 8.0, 50.0, 16.0, "点击恢复", 10.0, TextTone::Blue, false);
                b.label(cx + 16.0, ry + 26.0, cw - 32.0, 18.0, &truncate(&entry.data.replace('\n', " "), 40), 12.0, TextTone::Normal, false);
                b.push(cx + 1.0, ry, cw - 2.0, row_h - 1.0, WKind::Button {
                    act: Act::RestoreHistory(entry.id.clone()),
                    style: BtnStyle::HistoryItem,
                    icon: None,
                });
            }
            if snap.history.len() > 6 {
                let pages = snap.history.len().div_ceil(6);
                let py = cy + ch - 34.0;
                b.button(cx + 16.0, py, 76.0, 24.0, "‹ 上一页", Act::HistoryPage(-1), BtnStyle::Secondary);
                b.label_c(cx + 100.0, py + 3.0, cw - 200.0, 18.0, &format!("{}/{}", page + 1, pages), 11.0, TextTone::Muted, false);
                b.button(cx + cw - 92.0, py, 76.0, 24.0, "下一页 ›", Act::HistoryPage(1), BtnStyle::Secondary);
            }
        }
    }
    // 权限引导弹窗（屏幕录制等）
    if let Some(kind) = &snap.permission_prompt {
        let (title, lines): (&str, [&str; 3]) = match kind.as_str() {
            "screen_capture" => (
                "需要「屏幕录制」权限",
                [
                    "截图前需要获得屏幕录制权限。请前往：",
                    "系统设置 → 隐私与安全性 → 屏幕录制",
                    "打开 MomentOCR 开关后返回重试。",
                ],
            ),
            _ => (
                "需要系统权限",
                [
                    "当前操作缺少必要的系统权限。",
                    "请前往系统设置中开启对应权限。",
                    "开启后返回重试。",
                ],
            ),
        };
        let cw = 420.0f32.min(win_w - 40.0);
        let ch = 200.0f32;
        let cx = (win_w - cw) / 2.0;
        let cy = (win_h - ch) / 2.0;
        b.push(0.0, 0.0, win_w, win_h, WKind::Scrim(Act::DismissPermission));
        b.panel(cx, cy, cw, ch, rgb(0xFFFFFF), 12.0, Some((rgb(0xE5E5EA), 1.0)));
        b.label(cx + 20.0, cy + 16.0, cw - 40.0, 24.0, title, 16.0, TextTone::Normal, true);
        for (i, line) in lines.iter().enumerate() {
            b.label(
                cx + 20.0,
                cy + 54.0 + i as f32 * 20.0,
                cw - 40.0,
                18.0,
                line,
                12.5,
                if i == 0 { TextTone::Normal } else { TextTone::Muted },
                false,
            );
        }
        let btn_y = cy + ch - 46.0;
        let primary_w = 112.0f32;
        let secondary_w = 84.0f32;
        let gap = 10.0f32;
        let right = cx + cw - 20.0;
        b.button(
            right - secondary_w,
            btn_y,
            secondary_w,
            30.0,
            "稍后再说",
            Act::DismissPermission,
            BtnStyle::Secondary,
        );
        b.button(
            right - secondary_w - gap - primary_w,
            btn_y,
            primary_w,
            30.0,
            "打开系统设置",
            Act::OpenPermissionSettings(kind.clone()),
            BtnStyle::Primary,
        );
    }
    b.widgets
}

fn settings_card_start(b: &mut Builder, x: f32, y: f32, w: f32, h: f32, title: &str) -> f32 {
    b.panel(x, y, w, h, rgb(0xFFFFFF), 12.0, Some((rgba(0x0000000A), 0.5)));
    b.label(x + 16.0, y + 14.0, w - 32.0, 20.0, title, 15.0, TextTone::Normal, true);
    y + 14.0 + 20.0 + 6.0
}

fn settings_select_row(b: &mut Builder, x: f32, y: f32, w: f32, label_w: f32, label: &str, value: &str, act: Act) {
    b.label(x, y + 6.0, label_w, 20.0, label, 13.0, TextTone::Normal, false);
    b.select(x + label_w + 8.0, y, (w - label_w - 8.0).max(70.0), 32.0, value, act);
}

fn settings_checkbox_row(b: &mut Builder, x: f32, y: f32, w: f32, label: &str, act: Act, checked: bool) {
    b.checkbox(x, y, w, label, act, checked);
}

struct ListProviderConfig {
    provider: &'static str,
    default_base: &'static str,
    endpoint_key: bool,
}

fn plugin_list_config(id: &str) -> Option<ListProviderConfig> {
    let (provider, base, endpoint_key) = match id {
        "openai-vision" | "openai-translate" => ("openai", "https://api.openai.com/v1", false),
        "local-llm" => ("ollama", "http://localhost:11434", true),
        "qwen-vision" | "qwen-translate" => (
            "openai",
            "https://trial.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
            false,
        ),
        "zhipu-vision" | "zhipu-translate" => {
            ("openai", "https://open.bigmodel.cn/api/paas/v4", false)
        }
        "doubao-vision" | "doubao-translate" => (
            "openai",
            "https://ark.cn-beijing.volces.com/api/v3",
            false,
        ),
        "gemini-vision" | "gemini-translate" => (
            "openai",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            false,
        ),
        "mimo-vision" | "mimo-translate" => ("openai", "https://api.xiaomimimo.com/v1", false),
        "deepseek-translate" => ("openai", "https://api.deepseek.com/v1", false),
        "claude-vision" | "claude-translate" => {
            ("anthropic", "https://api.anthropic.com/v1", false)
        }
        _ => return None,
    };
    Some(ListProviderConfig {
        provider,
        default_base: base,
        endpoint_key,
    })
}

fn plugin_defaults(id: &str) -> &'static [(&'static str, &'static str)] {
    match id {
        "openai-vision" => &[
            ("model", "gpt-4o"),
            ("baseUrl", "https://api.openai.com/v1"),
            ("maxTokens", "1024"),
        ],
        "local-llm" => &[("endpoint", "http://localhost:11434"), ("model", "llava")],
        "qwen-vision" => &[
            ("model", "qwen-vl-max"),
            ("baseUrl", "https://trial.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"),
            ("maxTokens", "1024"),
        ],
        "zhipu-vision" => &[
            ("model", "glm-4v"),
            ("baseUrl", "https://open.bigmodel.cn/api/paas/v4"),
            ("maxTokens", "1024"),
        ],
        "doubao-vision" => &[
            ("model", "doubao-vision-pro-32k"),
            ("baseUrl", "https://ark.cn-beijing.volces.com/api/v3"),
            ("maxTokens", "1024"),
        ],
        "gemini-vision" => &[
            ("model", "gemini-1.5-flash"),
            ("baseUrl", "https://generativelanguage.googleapis.com/v1beta/openai"),
            ("maxTokens", "1024"),
        ],
        "mimo-vision" => &[
            ("baseUrl", "https://api.xiaomimimo.com/v1"),
            ("maxTokens", "1024"),
        ],
        "claude-vision" => &[
            ("model", "claude-sonnet-4-5"),
            ("baseUrl", "https://api.anthropic.com/v1"),
            ("maxTokens", "1024"),
        ],
        "openai-translate" => &[
            ("model", "gpt-4o"),
            ("baseUrl", "https://api.openai.com/v1"),
        ],
        "qwen-translate" => &[
            ("model", "qwen-turbo"),
            ("baseUrl", "https://trial.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"),
        ],
        "zhipu-translate" => &[
            ("model", "glm-4-flash"),
            ("baseUrl", "https://open.bigmodel.cn/api/paas/v4"),
        ],
        "doubao-translate" => &[
            ("model", "doubao-pro-32k"),
            ("baseUrl", "https://ark.cn-beijing.volces.com/api/v3"),
        ],
        "gemini-translate" => &[
            ("model", "gemini-1.5-flash"),
            ("baseUrl", "https://generativelanguage.googleapis.com/v1beta/openai"),
        ],
        "mimo-translate" => &[("baseUrl", "https://api.xiaomimimo.com/v1")],
        "deepseek-translate" => &[
            ("model", "deepseek-chat"),
            ("baseUrl", "https://api.deepseek.com/v1"),
        ],
        "claude-translate" => &[
            ("model", "claude-sonnet-4-5"),
            ("baseUrl", "https://api.anthropic.com/v1"),
        ],
        _ => &[],
    }
}

fn ensure_plugin_defaults(settings: &mut MainSettings, plugin: &str) -> bool {
    let defaults = plugin_defaults(plugin);
    if defaults.is_empty() {
        return false;
    }
    let entry = settings
        .plugin_settings
        .entry(plugin.to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let Some(obj) = entry.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for (key, value) in defaults {
        let missing = obj
            .get(*key)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().is_empty())
            .unwrap_or(true);
        if missing {
            obj.insert(
                (*key).to_string(),
                serde_json::Value::String((*value).to_string()),
            );
            changed = true;
        }
    }
    changed
}

fn setting_str(settings: &MainSettings, plugin: &str, key: &str) -> String {
    settings
        .plugin_settings
        .get(plugin)
        .and_then(|v| v.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn current_model(settings: &MainSettings, plugin: &str) -> String {
    let stored = setting_str(settings, plugin, "model");
    if !stored.trim().is_empty() {
        return stored;
    }
    plugin_defaults(plugin)
        .iter()
        .find(|(k, _)| *k == "model")
        .map(|(_, v)| (*v).to_string())
        .unwrap_or_default()
}

fn model_field_visible_message(ui: &UiState, plugin: &str) -> bool {
    ui.models_errors.contains_key(plugin)
        || ui
            .models
            .get(plugin)
            .map(|m| !m.is_empty())
            .unwrap_or(false)
}

fn model_field_height(ui: &UiState, plugin: &str) -> f32 {
    if plugin_list_config(plugin).is_none() {
        return 52.0;
    }
    if ui.manual_model.get(plugin).copied().unwrap_or(false) {
        return 52.0;
    }
    86.0 + if model_field_visible_message(ui, plugin) {
        22.0
    } else {
        0.0
    }
}

fn settings_fields_height(
    ui: &UiState,
    plugin: &str,
    keys: &[(&'static str, &'static str)],
) -> f32 {
    keys.iter()
        .map(|(key, _)| {
            if *key == "model" && plugin_list_config(plugin).is_some() {
                model_field_height(ui, plugin)
            } else {
                52.0
            }
        })
        .sum()
}

fn default_base_placeholder(plugin: &str) -> &'static str {
    plugin_list_config(plugin)
        .map(|c| c.default_base)
        .unwrap_or("默认")
}

const SUPPORTED_SHORTCUT_KEYS: [&str; 72] = [
    "BACKQUOTE", "BACKSLASH", "BRACKETLEFT", "BRACKETRIGHT", "COMMA", "EQUAL", "MINUS",
    "PERIOD", "QUOTE", "SEMICOLON", "SLASH", "BACKSPACE", "CAPSLOCK", "ENTER", "SPACE", "TAB",
    "DELETE", "END", "HOME", "INSERT", "PAGEDOWN", "PAGEUP", "PRINTSCREEN", "SCROLLLOCK",
    "ARROWDOWN", "ARROWLEFT", "ARROWRIGHT", "ARROWUP", "NUMLOCK", "ESCAPE", "PAUSE",
    "NUMPADADD", "NUMPADDECIMAL", "NUMPADDIVIDE", "NUMPADENTER", "NUMPADEQUAL",
    "NUMPADMULTIPLY", "NUMPADSUBTRACT", "NUMPAD0", "NUMPAD1", "NUMPAD2", "NUMPAD3", "NUMPAD4",
    "NUMPAD5", "NUMPAD6", "NUMPAD7", "NUMPAD8", "NUMPAD9", "F1", "F2", "F3", "F4", "F5", "F6",
    "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17", "F18", "F19",
    "F20", "F21", "F22", "F23", "F24",
];

fn shortcut_default(key: &str) -> &'static str {
    match key {
        "screenshot" => "CmdOrCtrl+Shift+S",
        "copy" => "CmdOrCtrl+Shift+C",
        _ => "CmdOrCtrl+Shift+T",
    }
}

fn shortcut_row_label(key: &str) -> &'static str {
    match key {
        "screenshot" => "截图识别",
        "copy" => "复制文本",
        _ => "翻译",
    }
}

fn normalize_key_token(token: &str) -> Option<String> {
    let upper = token.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return None;
    }
    if let Some(alias) = match upper.as_str() {
        "ESC" => Some("ESCAPE"),
        "UP" => Some("ARROWUP"),
        "DOWN" => Some("ARROWDOWN"),
        "LEFT" => Some("ARROWLEFT"),
        "RIGHT" => Some("ARROWRIGHT"),
        "`" => Some("BACKQUOTE"),
        "\\" => Some("BACKSLASH"),
        "[" => Some("BRACKETLEFT"),
        "]" => Some("BRACKETRIGHT"),
        "," => Some("COMMA"),
        "=" => Some("EQUAL"),
        "-" => Some("MINUS"),
        "." => Some("PERIOD"),
        "'" => Some("QUOTE"),
        ";" => Some("SEMICOLON"),
        "/" => Some("SLASH"),
        _ => None,
    } {
        return Some(alias.to_string());
    }
    if let Some(rest) = upper.strip_prefix("KEY") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_uppercase() {
            return Some(rest.to_string());
        }
    }
    if let Some(rest) = upper.strip_prefix("DIGIT") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
            return Some(rest.to_string());
        }
    }
    Some(upper)
}

fn normalize_shortcut(combo: &str) -> Option<String> {
    let tokens: Vec<&str> = combo
        .split('+')
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut mods: Vec<&'static str> = Vec::new();
    let mut key: Option<String> = None;
    for token in tokens {
        let upper = token.to_ascii_uppercase();
        if let Some(m) = match upper.as_str() {
            "CMDORCTRL" | "CMDORCONTROL" | "COMMANDORCONTROL" | "COMMANDORCTRL" => Some("CmdOrCtrl"),
            "CONTROL" | "CTRL" => Some("Control"),
            "SHIFT" => Some("Shift"),
            "ALT" | "OPTION" => Some("Alt"),
            "SUPER" | "COMMAND" | "CMD" | "WIN" | "META" => Some("Super"),
            _ => None,
        } {
            if !mods.contains(&m) {
                mods.push(m);
            }
            continue;
        }
        if key.is_some() {
            return None;
        }
        key = Some(normalize_key_token(token)?);
    }
    let key = key?;
    let mut parts: Vec<String> = Vec::new();
    for m in ["CmdOrCtrl", "Control", "Shift", "Alt", "Super"] {
        if mods.contains(&m) {
            parts.push(m.to_string());
        }
    }
    parts.push(key);
    Some(parts.join("+"))
}

fn is_supported_shortcut_key(key: &str) -> bool {
    if key.len() == 1 {
        let b = key.as_bytes()[0] as char;
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return true;
        }
    }
    SUPPORTED_SHORTCUT_KEYS.contains(&key)
}

fn is_function_key(key: &str) -> bool {
    if let Some(rest) = key.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            return (1..=24).contains(&n) && !rest.starts_with('0');
        }
    }
    false
}

fn validate_shortcut(combo: &str) -> Option<String> {
    if combo.trim().is_empty() {
        return None;
    }
    let Some(canonical) = normalize_shortcut(combo) else {
        return Some("这个组合无法识别，请重新录制".to_string());
    };
    let parts: Vec<&str> = canonical.split('+').collect();
    let key = *parts.last().unwrap_or(&"");
    let mods = &parts[..parts.len().saturating_sub(1)];
    if !is_supported_shortcut_key(key) {
        return Some("这个按键不支持，请换一个组合".to_string());
    }
    if key == "ESCAPE" {
        return Some("Esc 是录制时的「取消」键，不能录成快捷键".to_string());
    }
    if !cfg!(target_os = "macos") && mods.contains(&"Super") {
        return Some("Win 组合键由 Windows 系统保留，无法注册，请改用 Ctrl / Alt / Shift".to_string());
    }
    if mods.is_empty() && !is_function_key(key) {
        return Some("必须配合 Ctrl / Alt / Shift 使用，否则这个键会被本应用独占".to_string());
    }
    None
}

fn is_modifier_only_key(lower: &str) -> bool {
    matches!(
        lower,
        "control"
            | "ctrl"
            | "shift"
            | "alt"
            | "option"
            | "meta"
            | "cmd"
            | "command"
            | "super"
            | "win"
            | "capslock"
            | "numlock"
            | "scrolllock"
            | "fn"
            | "function"
            | "altgraph"
            | "dead"
            | "process"
    )
}

fn key_token_from_keystroke(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    if lower.chars().count() == 1 {
        let c = lower.chars().next().unwrap();
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase().to_string());
        }
    }
    let named = match lower.as_str() {
        " " | "space" | "spacebar" => Some("SPACE"),
        "escape" | "esc" => Some("ESCAPE"),
        "enter" | "return" => Some("ENTER"),
        "tab" => Some("TAB"),
        "backspace" => Some("BACKSPACE"),
        "delete" | "del" => Some("DELETE"),
        "insert" | "ins" => Some("INSERT"),
        "home" => Some("HOME"),
        "end" => Some("END"),
        "pageup" | "pgup" => Some("PAGEUP"),
        "pagedown" | "pgdn" => Some("PAGEDOWN"),
        "up" | "arrowup" => Some("ARROWUP"),
        "down" | "arrowdown" => Some("ARROWDOWN"),
        "left" | "arrowleft" => Some("ARROWLEFT"),
        "right" | "arrowright" => Some("ARROWRIGHT"),
        "printscreen" | "print" => Some("PRINTSCREEN"),
        "`" | "~" => Some("BACKQUOTE"),
        "\\" | "|" => Some("BACKSLASH"),
        "[" | "{" => Some("BRACKETLEFT"),
        "]" | "}" => Some("BRACKETRIGHT"),
        "," | "<" => Some("COMMA"),
        "=" | "+" => Some("EQUAL"),
        "-" | "_" => Some("MINUS"),
        "." | ">" => Some("PERIOD"),
        "'" | "\"" => Some("QUOTE"),
        ";" | ":" => Some("SEMICOLON"),
        "/" | "?" => Some("SLASH"),
        "!" => Some("1"),
        "@" => Some("2"),
        "#" => Some("3"),
        "$" => Some("4"),
        "%" => Some("5"),
        "^" => Some("6"),
        "&" => Some("7"),
        "*" => Some("8"),
        "(" => Some("9"),
        ")" => Some("0"),
        _ => None,
    };
    if let Some(token) = named {
        return Some(token.to_string());
    }
    let upper = lower.to_ascii_uppercase();
    if is_supported_shortcut_key(&upper) {
        return Some(upper);
    }
    None
}

fn shortcut_from_keystroke(ks: &gpui::Keystroke) -> Result<String, String> {
    let mac = cfg!(target_os = "macos");
    let mut mods: Vec<&'static str> = Vec::new();
    if mac {
        if ks.modifiers.platform {
            mods.push("CmdOrCtrl");
        }
        if ks.modifiers.control {
            mods.push("Control");
        }
    } else {
        if ks.modifiers.control {
            mods.push("CmdOrCtrl");
        }
        if ks.modifiers.platform {
            mods.push("Super");
        }
    }
    if ks.modifiers.shift {
        mods.push("Shift");
    }
    if ks.modifiers.alt {
        mods.push("Alt");
    }
    let key = key_token_from_keystroke(&ks.key)
        .ok_or_else(|| "这个按键不支持作为快捷键，请换一个组合".to_string())?;
    let mut parts: Vec<String> = mods.into_iter().map(|s| s.to_string()).collect();
    parts.push(key);
    let combo = parts.join("+");
    if let Some(issue) = validate_shortcut(&combo) {
        return Err(issue);
    }
    Ok(combo)
}

fn format_shortcut(combo: &str) -> String {
    if combo.trim().is_empty() {
        return "未启用".to_string();
    }
    let mac = cfg!(target_os = "macos");
    let tokens: Vec<String> = combo
        .split('+')
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(|token| {
            let upper = token.to_ascii_uppercase();
            match upper.as_str() {
                "CMDORCTRL" => if mac { "⌘" } else { "Ctrl" }.to_string(),
                "CONTROL" => if mac { "⌃" } else { "Ctrl" }.to_string(),
                "SHIFT" => if mac { "⇧" } else { "Shift" }.to_string(),
                "ALT" => if mac { "⌥" } else { "Alt" }.to_string(),
                "SUPER" => if mac { "⌘" } else { "Win" }.to_string(),
                "ESCAPE" => "Esc".to_string(),
                "ARROWUP" => "↑".to_string(),
                "ARROWDOWN" => "↓".to_string(),
                "ARROWLEFT" => "←".to_string(),
                "ARROWRIGHT" => "→".to_string(),
                "SPACE" => "Space".to_string(),
                "PAGEUP" => "PgUp".to_string(),
                "PAGEDOWN" => "PgDn".to_string(),
                _ => token.to_string(),
            }
        })
        .collect();
    tokens.join(if mac { " " } else { " + " })
}

fn shortcut_warning(ui: &UiState, snap: &MainSnapshot, key: &str, value: &str) -> Option<String> {
    let editing = ui.shortcut_recording.as_deref() == Some(key);
    if editing {
        return ui.shortcut_capture_error.clone();
    }
    let issue = snap
        .shortcut_issues
        .iter()
        .find(|f| f.message.starts_with(shortcut_row_label(key)))
        .map(|f| f.message.clone());
    ui.shortcut_capture_error
        .clone()
        .or(issue)
        .or_else(|| validate_shortcut(value))
}

fn shortcut_warning_height(msg: &str) -> f32 {
    if msg.chars().count() > 26 { 36.0 } else { 18.0 }
}

fn settings_fields(
    b: &mut Builder,
    ui: &UiState,
    x: f32,
    y: f32,
    w: f32,
    plugin: &str,
    keys: &[(&'static str, &'static str)],
    snap: &MainSnapshot,
) -> f32 {
    let mut cy = y;
    let configured = snap.configured_keys.iter().any(|p| p == plugin);
    for (key, label) in keys {
        if *key == "model" && plugin_list_config(plugin).is_some() {
            b.label(x, cy, w, 16.0, label, 12.0, TextTone::Muted, false);
            let manual = ui.manual_model.get(plugin).copied().unwrap_or(false);
            if manual {
                b.button(
                    x + w - 44.0,
                    cy - 2.0,
                    44.0,
                    20.0,
                    "下拉",
                    Act::ToggleManualModel(plugin.to_string()),
                    BtnStyle::BackLink,
                );
                let value = plugin_field_value(snap, plugin, key);
                let placeholder = current_model(&snap.settings, plugin);
                b.field(
                    x,
                    cy + 18.0,
                    w,
                    30.0,
                    Field::Plugin {
                        plugin: plugin.to_string(),
                        key,
                    },
                    value,
                    if placeholder.is_empty() {
                        "模型名称"
                    } else {
                        &placeholder
                    },
                );
                cy += 52.0;
            } else {
                b.button(
                    x + w - 40.0,
                    cy - 2.0,
                    40.0,
                    20.0,
                    "手动",
                    Act::ToggleManualModel(plugin.to_string()),
                    BtnStyle::BackLink,
                );
                let current = current_model(&snap.settings, plugin);
                let display = if current.is_empty() {
                    "点击拉取后选择".to_string()
                } else {
                    truncate(&current, 18)
                };
                b.select(
                    x,
                    cy + 18.0,
                    w,
                    30.0,
                    &display,
                    Act::CycleModel(plugin.to_string()),
                );
                let loading = ui.models_loading.as_deref() == Some(plugin);
                b.button(
                    x,
                    cy + 52.0,
                    w,
                    28.0,
                    if loading {
                        "拉取中..."
                    } else {
                        "拉取模型列表"
                    },
                    Act::FetchModels(plugin.to_string()),
                    if loading {
                        BtnStyle::Secondary
                    } else {
                        BtnStyle::Primary
                    },
                );
                cy += 86.0;
                if let Some(err) = ui.models_errors.get(plugin) {
                    b.label(x, cy, w, 18.0, err, 11.0, TextTone::Error, false);
                    cy += 22.0;
                } else if let Some(models) = ui.models.get(plugin) {
                    if !models.is_empty() {
                        b.label(
                            x,
                            cy,
                            w,
                            18.0,
                            &format!("已拉取 {} 个模型", models.len()),
                            11.0,
                            TextTone::Ok,
                            false,
                        );
                        cy += 22.0;
                    }
                }
            }
            continue;
        }
        b.label(x, cy, w, 16.0, label, 12.0, TextTone::Muted, false);
        let value = plugin_field_value(snap, plugin, key);
        let placeholder: String = if *key == "apiKey" {
            if configured {
                "已配置（留空保持不变）".to_string()
            } else {
                "未配置".to_string()
            }
        } else {
            match *key {
                "baseUrl" | "endpoint" => default_base_placeholder(plugin).to_string(),
                "model" => {
                    let d = current_model(&snap.settings, plugin);
                    if d.is_empty() { "默认模型".to_string() } else { d }
                }
                "maxTokens" => "1024".to_string(),
                _ => String::new(),
            }
        };
        b.field(
            x,
            cy + 18.0,
            w,
            30.0,
            Field::Plugin {
                plugin: plugin.to_string(),
                key,
            },
            value,
            &placeholder,
        );
        cy += 52.0;
    }
    cy
}

const TRANSLATE_QUANTS: [(&str, &str, u64); 2] = [
    ("light", "轻量（约 789 MB，内存约 1.1 GB，翻译稍慢）", 789),
    ("standard", "标准（约 1081 MB，内存约 2.1 GB，翻译最快）", 1081),
];

fn selected_translate_quant(settings: &MainSettings) -> String {
    settings
        .plugin_settings
        .get("hymt-translate")
        .and_then(|v| v.get("quant"))
        .and_then(|v| v.as_str())
        .filter(|q| *q == "light" || *q == "standard")
        .unwrap_or("light")
        .to_string()
}

fn translate_quant_label(id: &str) -> &'static str {
    TRANSLATE_QUANTS
        .iter()
        .find(|(q, _, _)| *q == id)
        .map(|(_, label, _)| *label)
        .unwrap_or(TRANSLATE_QUANTS[0].1)
}

fn translate_quant_short(id: &str) -> &'static str {
    if id == "standard" {
        "标准"
    } else {
        "轻量"
    }
}

fn to_mb(bytes: u64) -> u64 {
    (bytes as f64 / 1_048_576.0).round() as u64
}

fn component_status_of<'a>(
    components: &'a ComponentsStatus,
    id: &str,
) -> &'a ComponentStatusInfo {
    match id {
        "ocr" => &components.ocr,
        "indra" => &components.indra,
        _ => &components.translate,
    }
}

fn component_panel_height(ui: &UiState, id: &str) -> f32 {
    let busy = ui.component_busy.as_deref() == Some(id);
    let has_progress = busy && ui.component_progress.is_some();
    let has_msg = ui.component_msgs.contains_key(id);
    let installed = ui
        .components
        .as_ref()
        .map(|c| component_status_of(c, id).installed)
        .unwrap_or(false);
    let mut h = 12.0 + 20.0 + 6.0 + 26.0 + 8.0;
    if id == "translate" && !installed && ui.components.is_some() {
        h += 36.0;
    }
    if id == "translate" && installed {
        h += 34.0;
    }
    if has_progress {
        h += 46.0;
    }
    if has_msg {
        h += 24.0;
    }
    h += 174.0;
    h + 12.0
}

fn build_component_panel(
    b: &mut Builder,
    ui: &UiState,
    id: &'static str,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    let h = component_panel_height(ui, id);
    b.panel(x, y, w, h, rgb(0xF2F2F7), 12.0, None);
    let px = x + 12.0;
    let pw = (w - 24.0).max(120.0);
    let title = match id {
        "ocr" => "本地识别引擎：",
        "indra" => "Indra 识别引擎：",
        _ => "本地翻译模型：",
    };
    let status = ui
        .components
        .as_ref()
        .map(|c| component_status_of(c, id).clone());
    let state_text = if let Some(st) = &status {
        if st.installed {
            format!(
                "已安装 {}",
                if st.version.is_empty() { "已就绪" } else { &st.version }
            )
        } else {
            "未安装".to_string()
        }
    } else if ui.components_error.is_some() {
        "读取失败".to_string()
    } else {
        "读取中…".to_string()
    };
    let busy = ui.component_busy.as_deref() == Some(id);
    let installed = status.as_ref().map(|s| s.installed).unwrap_or(false);
    b.label(
        px,
        y + 12.0,
        pw,
        20.0,
        &format!("{title}{state_text}"),
        13.0,
        TextTone::Normal,
        false,
    );

    let btn_h = 26.0;
    let refresh_w = 44.0;
    let action_x = px + refresh_w + 4.0;
    let action_w = (pw - refresh_w - 4.0).max(60.0);
    b.button(
        px,
        y + 38.0,
        refresh_w,
        btn_h,
        "检测",
        Act::RefreshComponents,
        BtnStyle::Secondary,
    );
    if busy {
        b.button(
            action_x,
            y + 38.0,
            action_w,
            btn_h,
            "下载中…",
            Act::InstallComponent(id),
            BtnStyle::Secondary,
        );
    } else if installed {
        b.button(
            action_x,
            y + 38.0,
            action_w,
            btn_h,
            "移除",
            Act::RemoveComponent(id),
            BtnStyle::Secondary,
        );
    } else if status.is_some() {
        b.button(
            action_x,
            y + 38.0,
            action_w,
            btn_h,
            "下载并安装",
            Act::InstallComponent(id),
            BtnStyle::Primary,
        );
    }

    let mut cy = y + 12.0 + 20.0 + 6.0 + 26.0 + 8.0;

    if id == "translate" {
        if !installed && status.is_some() {
            let quant = selected_translate_quant(
                &ui.snapshot
                    .as_ref()
                    .map(|s| s.settings.clone())
                    .unwrap_or_default(),
            );
            b.label(px, cy + 7.0, 40.0, 18.0, "精度:", 12.0, TextTone::Muted, false);
            b.select(
                px + 44.0,
                cy + 2.0,
                (pw - 44.0).max(60.0),
                30.0,
                translate_quant_short(&quant),
                Act::CycleTranslateQuant,
            );
            cy += 36.0;
        } else if installed {
            let quant = status.as_ref().map(|s| s.quant.clone()).unwrap_or_default();
            if !quant.is_empty() {
                b.label(
                    px,
                    cy,
                    pw,
                    32.0,
                    &format!(
                        "当前精度：{}（换档需先移除重装）",
                        translate_quant_label(&quant)
                    ),
                    11.0,
                    TextTone::Muted,
                    false,
                );
                cy += 34.0;
            }
        }
    }

    if busy {
        if let Some((_stage, percent, detail)) = &ui.component_progress {
            let pct = (*percent).min(100);
            b.panel(px, cy + 4.0, pw, 6.0, rgb(0xE5E5EA), 3.0, None);
            let fill = (pw * pct as f32 / 100.0).max(1.0);
            b.panel(px, cy + 4.0, fill, 6.0, rgb(0x007AFF), 3.0, None);
            b.label(px, cy + 16.0, pw, 28.0, detail, 11.0, TextTone::Muted, false);
            cy += 46.0;
        }
    }

    if let Some(msg) = ui.component_msgs.get(id) {
        let failed = msg.starts_with("安装失败") || msg.starts_with("移除失败");
        b.label(
            px,
            cy,
            pw,
            20.0,
            msg,
            12.0,
            if failed { TextTone::Error } else { TextTone::Ok },
            false,
        );
        cy += 24.0;
    }

    let desc = if let Some(err) = &ui.components_error {
        format!("读取组件状态失败：{err}")
    } else if let Some(st) = &status {
        let comps = ui.components.as_ref().unwrap();
        match id {
            "translate" => {
                if st.installed {
                    format!(
                        "占用磁盘约 {} MB，翻译离线可用、不上传文本{}；模型装在应用自己的目录里，不动系统环境，移除时整个删除、需要时重新下载。",
                        to_mb(st.disk_bytes),
                        if comps.translate_runtime_bundled {
                            "（本安装包已内置 llama.cpp 推理器，无需下载）"
                        } else {
                            ""
                        }
                    )
                } else {
                    let quant = selected_translate_quant(
                        &ui.snapshot
                            .as_ref()
                            .map(|s| s.settings.clone())
                            .unwrap_or_default(),
                    );
                    format!(
                        "下载腾讯混元 HY-MT1.5-1.8B 翻译模型（33 语互译，{}档约 {} MB）{}，支持界面提供的 10 种目标语言，安装后离线可用、无需 API Key。",
                        translate_quant_short(&quant),
                        st.download_mb,
                        if comps.translate_runtime_bundled {
                            "（推理器已内置，无需下载）"
                        } else {
                            "和 llama.cpp 推理器"
                        }
                    )
                }
            }
            _ => {
                let intro = if id == "ocr" {
                    "RapidOCR（PP-OCRv6）：本地识别、离线可用、不上传图片。装进应用自己的目录，不需要系统里预先装 Python。"
                } else {
                    "Datalab Indra（ONNX Runtime，CPU 本地识别，支持中英等 80+ 语言）。模型权重使用修改版 OpenRAIL-M 许可：个人与研究免费，商用需自行确认许可。"
                };
                if st.installed {
                    format!(
                        "占用磁盘约 {} MB，装在应用自己的目录里，不动系统环境；移除时只删这个组件的文件（两个组件都移除后运行时一起清掉）。",
                        to_mb(st.disk_bytes)
                    )
                } else {
                    let runtime_hint = if comps.runtime_installed {
                        String::new()
                    } else if comps.runtime_bundled {
                        "，安装包已内置 Python 运行时，安装时优先解压".to_string()
                    } else {
                        format!(
                            "，首次还需下载共享运行时约 {} MB",
                            comps.runtime_download_mb
                        )
                    };
                    format!(
                        "{intro}按需下载：约 {} MB{runtime_hint}，磁盘约 {} MB，不改动也不需要系统里预先装 Python。",
                        st.download_mb, st.disk_mb
                    )
                }
            }
        }
    } else {
        "正在读取本地组件状态…".to_string()
    };
    b.label(px, cy, pw, 170.0, &desc, 11.0, TextTone::Gray2, false);
    h
}

fn build_settings(b: &mut Builder, ui: &UiState, snap: &MainSnapshot) {
    let win_w = ui.win_w;
    let win_h = ui.win_h;
    // 旧版设置页顶栏：返回 + 居中标题
    b.panel(0.0, 0.0, win_w, 40.0, rgba(0xFFFFFFF5), 0.0, None);
    b.panel(0.0, 39.5, win_w, 1.0, rgb(0xE5E5EA), 0.0, None);
    b.button(8.0, 8.0, 86.0, 24.0, "← 返回", Act::SettingsBack, BtnStyle::BackLink);
    b.label_c(win_w / 2.0 - 60.0, 11.0, 120.0, 20.0, "设置", 14.0, TextTone::Normal, false);
    let mut cy = 40.0;
    cy += build_update_banner(b, snap, cy, win_w);
    // 左侧导航
    b.panel(0.0, cy, 200.0, win_h - cy, rgb(0xF2F2F7), 0.0, None);
    b.panel(199.5, cy, 1.0, win_h - cy, rgb(0xE5E5EA), 0.0, None);
    let pages = [
        (SettingsPage::General, "常规"),
        (SettingsPage::Config, "配置"),
        (SettingsPage::Screenshot, "截图"),
        (SettingsPage::Api, "接口"),
        (SettingsPage::Shortcuts, "快捷键"),
        (SettingsPage::Update, "更新"),
        (SettingsPage::About, "关于"),
    ];
    for (i, (page, label)) in pages.iter().enumerate() {
        let y = cy + 12.0 + i as f32 * 34.0;
        let style = if ui.settings_page == *page { BtnStyle::SidebarActive } else { BtnStyle::SidebarIdle };
        b.button(8.0, y, 184.0, 32.0, label, Act::SettingsPage(*page), style);
    }
    // 右侧内容区（可滚动，按内容裁剪）
    let content_x = 201.0f32;
    let content_w = win_w - content_x;
    b.panel(content_x, cy, content_w, win_h - cy, rgb(0xF2F2F7), 0.0, None);
    let mut page = Builder::new(ui);
    let x0 = content_x + 20.0;
    let card_w = (content_w - 40.0).max(200.0);
    let inner_x = x0 + 16.0;
    let inner_w = card_w - 32.0;
    let settings = &snap.settings;
    let mut y = cy + 12.0;
    match ui.settings_page {
        SettingsPage::General => {
            let h = 84.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "启动时");
            settings_checkbox_row(&mut page, inner_x, py, inner_w, "开机时自动启动", Act::ToggleAutoStart, settings.startup.auto_start);
            y += h + 10.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "识别后");
            settings_checkbox_row(&mut page, inner_x, py, inner_w, "识别后复制到剪贴板", Act::ToggleAutoCopy, settings.after_recognize.auto_copy);
            y += h + 10.0;
            let h = 158.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "语言设置");
            settings_select_row(&mut page, inner_x, py, inner_w, 80.0, "翻译目标", &settings.language.translate_target, Act::CycleTarget(1));
            py += 36.0;
            settings_select_row(&mut page, inner_x, py, inner_w, 80.0, "翻译结果显示", &settings.language.translate_layout, Act::ToggleTranslateRight);
            py += 38.0;
            page.label(inner_x, py, inner_w, 28.0, "翻译结果独立成框，显示在识别原文的下方或右侧", 11.0, TextTone::Gray2, false);
        }
        SettingsPage::Config => {
            let cell_w = (inner_w - 12.0) / 2.0;
            let col2 = inner_x + cell_w + 12.0;
            let h = 124.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "样式");
            settings_select_row(&mut page, inner_x, py, cell_w, 56.0, "字体大小", &settings.style.font_size, Act::CycleFontSize);
            settings_select_row(&mut page, col2, py, cell_w, 56.0, "字体样式", &settings.style.font_style, Act::CycleFontStyle);
            py += 34.0;
            settings_checkbox_row(&mut page, inner_x, py + 2.0, cell_w, "首行缩进", Act::ToggleFirstLineIndent, settings.style.first_line_indent);
            settings_select_row(&mut page, col2, py, cell_w, 56.0, "段落对齐", &settings.style.paragraph_align, Act::CycleAlign);
            y += h + 10.0;
            let h = 88.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "设置");
            settings_select_row(&mut page, inner_x, py, 300.0, 70.0, "字数统计", &settings.config.word_count_mode, Act::ToggleCharCount);
            y += h + 10.0;
            let h = 124.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "快捷操作");
            settings_select_row(&mut page, inner_x, py, cell_w, 56.0, "关闭软件", &settings.quick_action.close_action, Act::ToggleCloseToTray);
            settings_select_row(&mut page, col2, py, cell_w, 56.0, "单击托盘", &settings.quick_action.tray_click, Act::ToggleTrayShow);
            py += 34.0;
            settings_select_row(&mut page, inner_x, py, cell_w, 56.0, "Dock 栏", &settings.quick_action.dock_icon, Act::ToggleDockResident);
            y += h + 10.0;
            let h = 120.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "数据管理");
            page.button(inner_x, py, 76.0, 28.0, "清除缓存", Act::ClearCache, BtnStyle::Danger);
            page.label(inner_x, py + 36.0, inner_w, 16.0, "清除临时文件和识别历史", 11.0, TextTone::Gray2, false);
        }
        SettingsPage::Screenshot => {
            let h = 84.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "截图设置");
            settings_checkbox_row(&mut page, inner_x, py, inner_w, "截图时隐藏主窗口", Act::ToggleHideMain, settings.screenshot.hide_main_window);
            py += 28.0;
            let _ = py;
        }
        SettingsPage::Api => {
            let ocr_plugin = settings.active_ocr_plugin.clone();
            let ocr_name = active_ocr_meta(snap).map(|p| p.name.clone()).unwrap_or_else(|| ocr_plugin.clone());
            let ocr_fields: Vec<(&'static str, &'static str)> = match ocr_plugin.as_str() {
                "local-llm" => vec![("endpoint", "Ollama 地址"), ("model", "模型名称")],
                "openai-vision" => vec![("apiKey", "API Key"), ("model", "模型"), ("maxTokens", "最大Token数")],
                "qwen-vision" | "zhipu-vision" | "doubao-vision" | "gemini-vision" | "mimo-vision" | "claude-vision" => {
                    vec![("apiKey", "API Key"), ("model", "模型"), ("baseUrl", "Base URL"), ("maxTokens", "最大Token数")]
                }
                _ => vec![],
            };
            let half_w = ((card_w - 12.0) / 2.0).max(180.0);
            let inner_half = half_w - 32.0;
            let ocr_local_id: Option<&'static str> = match ocr_plugin.as_str() {
                "rapid-ocr" | "paddle-ocr" => Some("ocr"),
                "indra-ocr" => Some("indra"),
                _ => None,
            };
            let ocr_panel_h = ocr_local_id
                .map(|id| component_panel_height(ui, id))
                .unwrap_or(0.0);
            let ocr_warn_h = if ocr_plugin == "paddle-ocr" { 40.0 } else { 0.0 };
            let ocr_body_h = if !ocr_fields.is_empty() {
                settings_fields_height(ui, &ocr_plugin, &ocr_fields)
            } else if ocr_local_id.is_some() {
                0.0
            } else {
                18.0
            };
            let card_h = 40.0 + 84.0 + ocr_body_h
                + if ocr_panel_h > 0.0 { ocr_panel_h + 8.0 } else { 0.0 }
                + ocr_warn_h
                + 16.0;
            let mut py = settings_card_start(&mut page, x0, y, half_w, card_h, "OCR 引擎");
            page.label(inner_x, py, inner_half, 16.0, "选择引擎:", 12.0, TextTone::Muted, false);
            page.select(inner_x, py + 18.0, inner_half, 32.0, &ocr_name, Act::CycleOcr(1));
            page.label(inner_x, py + 58.0, inner_half, 18.0, "用于截图与文件识别", 11.0, TextTone::Gray2, false);
            let mut body_y = py + 84.0;
            if !ocr_fields.is_empty() {
                settings_fields(&mut page, ui, inner_x, body_y, inner_half, &ocr_plugin, &ocr_fields, snap);
            } else if let Some(id) = ocr_local_id {
                let ph = build_component_panel(&mut page, ui, id, inner_x, body_y, inner_half);
                body_y += ph + 4.0;
                if ocr_plugin == "paddle-ocr" {
                    page.label(
                        inner_x,
                        body_y + 2.0,
                        inner_half,
                        36.0,
                        "⚠ PaddleOCR 不随应用下载（paddlepaddle 就要 290 MB 以上），本地识别请用 RapidOCR",
                        11.0,
                        TextTone::Orange,
                        false,
                    );
                }
            } else {
                page.label(inner_x, body_y, inner_half, 18.0, "本地引擎，无需 API Key", 12.0, TextTone::Gray2, false);
            }
            let tr_plugin = settings.active_translation_plugin.clone();
            let tr_name = active_translate_meta(snap).map(|p| p.name.clone()).unwrap_or_else(|| tr_plugin.clone());
            let tr_local = tr_plugin == "hymt-translate";
            let tr_fields: Vec<(&'static str, &'static str)> = match tr_plugin.as_str() {
                "google-translate" | "hymt-translate" => vec![],
                _ => vec![("apiKey", "API Key"), ("model", "模型"), ("baseUrl", "Base URL")],
            };
            let tr_panel_h = if tr_local {
                component_panel_height(ui, "translate")
            } else {
                0.0
            };
            let tr_body_h = if !tr_fields.is_empty() {
                settings_fields_height(ui, &tr_plugin, &tr_fields)
            } else if tr_local {
                0.0
            } else {
                18.0
            };
            let card_h = 40.0 + 84.0 + tr_body_h
                + if tr_panel_h > 0.0 { tr_panel_h + 8.0 } else { 0.0 }
                + 16.0;
            let rx = x0 + half_w + 12.0;
            let rinner = rx + 16.0;
            let mut py = settings_card_start(&mut page, rx, y, half_w, card_h, "翻译服务");
            page.label(rinner, py, inner_half, 16.0, "选择翻译:", 12.0, TextTone::Muted, false);
            page.select(rinner, py + 18.0, inner_half, 32.0, &tr_name, Act::CycleTranslate(1));
            page.label(rinner, py + 58.0, inner_half, 18.0, "译文显示在独立翻译框", 11.0, TextTone::Gray2, false);
            let body_y = py + 84.0;
            if !tr_fields.is_empty() {
                settings_fields(&mut page, ui, rinner, body_y, inner_half, &tr_plugin, &tr_fields, snap);
            } else if tr_local {
                build_component_panel(&mut page, ui, "translate", rinner, body_y, inner_half);
            } else {
                page.label(rinner, body_y, inner_half, 18.0, "无需 API Key", 12.0, TextTone::Gray2, false);
            }
        }
        SettingsPage::Shortcuts => {
            let rows = [
                ("screenshot", settings.shortcuts.screenshot.clone()),
                ("copy", settings.shortcuts.copy.clone()),
                ("translate", settings.shortcuts.translate.clone()),
            ];
            let mut rows_h = 0.0f32;
            for (key, value) in &rows {
                let editing = ui.shortcut_recording.as_deref() == Some(*key);
                rows_h += 40.0;
                if editing {
                    rows_h += 20.0;
                }
                if let Some(w) = shortcut_warning(ui, snap, key, value) {
                    rows_h += shortcut_warning_height(&w);
                }
                rows_h += 8.0;
            }
            let h = 40.0 + 24.0 + 54.0 + rows_h + 12.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "全局快捷键");
            page.label(inner_x, py, inner_w, 18.0, "快捷键在应用后台也能生效。点击按钮后直接按下新组合，按 Esc 取消录制。", 12.0, TextTone::Muted, false);
            py += 24.0;
            page.panel(inner_x, py, inner_w, 44.0, rgba(0xFF950014), 8.0, None);
            page.label(inner_x + 8.0, py + 6.0, inner_w - 16.0, 34.0, "这些是系统级快捷键：注册之后，其他软件里同一个组合会被本应用接管。留空表示禁用。", 11.5, TextTone::Orange, false);
            py += 54.0;
            for (key, value) in rows {
                let editing = ui.shortcut_recording.as_deref() == Some(key);
                let rec_label = if editing {
                    "请按下快捷键…".to_string()
                } else {
                    format_shortcut(&value)
                };
                page.label(inner_x, py + 7.0, 76.0, 20.0, shortcut_row_label(key), 13.0, TextTone::Normal, false);
                page.button(
                    inner_x + 82.0,
                    py,
                    160.0,
                    32.0,
                    &rec_label,
                    Act::RecordShortcut(key),
                    if editing { BtnStyle::Primary } else { BtnStyle::Secondary },
                );
                let mut lx = inner_x + 82.0 + 160.0 + 6.0;
                let default = shortcut_default(key);
                if value != default {
                    page.button(lx, py + 5.0, 60.0, 22.0, "恢复默认", Act::ResetShortcut(key), BtnStyle::BackLink);
                    lx += 62.0;
                }
                if !value.is_empty() {
                    page.button(lx, py + 5.0, 40.0, 22.0, "禁用", Act::DisableShortcut(key), BtnStyle::BackLink);
                }
                py += 40.0;
                if editing {
                    page.label(
                        inner_x + 82.0,
                        py,
                        inner_w - 82.0,
                        18.0,
                        "需要配合 Ctrl / Alt / Shift 一起按；单独一个按键会独占整个系统的这个键",
                        11.0,
                        TextTone::Gray2,
                        false,
                    );
                    py += 20.0;
                }
                if let Some(w) = shortcut_warning(ui, snap, key, &value) {
                    let wh = shortcut_warning_height(&w);
                    page.label(
                        inner_x + 82.0,
                        py,
                        inner_w - 82.0,
                        wh,
                        &format!("⚠ {w}"),
                        11.0,
                        TextTone::Orange,
                        false,
                    );
                    py += wh;
                }
                py += 8.0;
            }
        }
        SettingsPage::Update => {
            let h = 176.0;
            let mut py = settings_card_start(&mut page, x0, y, card_w, h, "版本更新");
            page.label(inner_x, py, inner_w, 20.0, "当前版本: 0.4.1", 13.0, TextTone::Normal, false);
            py += 28.0;
            let busy = matches!(snap.update_phase.as_str(), "checking" | "downloading" | "installing");
            page.button(inner_x, py, 96.0, 36.0, if snap.update_phase == "checking" { "检查中..." } else { "检查更新" }, Act::CheckUpdate,
                if busy { BtnStyle::Secondary } else { BtnStyle::Primary });
            if snap.update_phase == "available" {
                page.button(inner_x + 108.0, py, 104.0, 36.0, "下载并安装", Act::InstallUpdate, BtnStyle::Success);
            }
            py += 46.0;
            let text = match snap.update_phase.as_str() {
                "checking" => "正在检查更新…".to_string(),
                "available" => format!("发现新版本 v{}", snap.update_version.clone().unwrap_or_default()),
                "downloading" => format!("正在下载 v{}…{}", snap.update_version.clone().unwrap_or_default(),
                    if snap.update_percent >= 0 { format!(" {}%", snap.update_percent) } else { String::new() }),
                "installing" => snap.update_message.clone().unwrap_or_else(|| "正在安装，应用即将重启…".to_string()),
                "done" => snap.update_message.clone().unwrap_or_else(|| "已是最新版本".to_string()),
                "error" => snap.update_message.clone().unwrap_or_else(|| "检查更新失败".to_string()),
                _ => String::new(),
            };
            if !text.is_empty() {
                page.label(inner_x, py, inner_w, 30.0, &text, 12.0, if snap.update_phase == "error" { TextTone::BannerRed } else { TextTone::Muted }, false);
            }
        }
        SettingsPage::About => {
            let cx = content_x + content_w / 2.0;
            page.push(cx - 40.0, cy + 44.0, 80.0, 80.0, WKind::Logo { size: 80.0 });
            page.label_c(cx - 100.0, cy + 136.0, 200.0, 28.0, "须臾OCR", 20.0, TextTone::Normal, true);
            page.label_c(cx - 100.0, cy + 170.0, 200.0, 18.0, "版本 0.4.1", 13.0, TextTone::Muted, false);
            page.label_c(x0, cy + 198.0, card_w, 48.0, "智能OCR桌面软件\n支持 PaddleOCR / RapidOCR / OpenAI / 通义千问 / 智谱 / 豆包 / Gemini / MiMo / DeepSeek / Claude / 本地LLM", 12.0, TextTone::Gray2, false);
        }
    }
    let _ = y;
    let scroll = ui.settings_scroll;
    for mut w in page.widgets {
        w.y -= scroll;
        if w.y + w.h > cy + 1.0 && w.y < win_h {
            b.widgets.push(w);
        }
    }
}

fn dispatch(shared: &Rc<RefCell<UiState>>, act: Act, window: &mut Window, cx: &mut App) {
    let mut send_msgs: Vec<AppToMain> = Vec::new();
    let mut preview_path: Option<String> = None;
    let mut preview_actual_path: Option<String> = None;
    let mut save = false;
    let mut quit = false;
    {
        let mut ui = shared.borrow_mut();
        let Some(snap) = ui.snapshot.clone() else {
            return;
        };
        let mut settings = snap.settings.clone();
        let mut local_only = false;
        if !matches!(&act, Act::RecordShortcut(_)) {
            ui.shortcut_recording = None;
            ui.shortcut_capture_error = None;
        }
        match act {
            Act::SetTab(tab) => {
                if tab == Tab::Settings && ui.tab != Tab::Settings {
                    ui.prev_tab = ui.tab;
                }
                ui.tab = tab;
                ui.menu_open = false;
                ui.settings_scroll = 0.0;
            }
            Act::SettingsBack => {
                ui.tab = if ui.prev_tab == Tab::Settings { Tab::Screenshot } else { ui.prev_tab };
                ui.menu_open = false;
            }
            Act::SettingsPage(page) => {
                ui.settings_page = page;
                ui.settings_scroll = 0.0;
                ui.shortcut_recording = None;
                ui.shortcut_capture_error = None;
                if page == SettingsPage::Api {
                    let ocr_plugin = settings.active_ocr_plugin.clone();
                    let tr_plugin = settings.active_translation_plugin.clone();
                    let mut defaults_changed = ensure_plugin_defaults(&mut settings, &ocr_plugin);
                    defaults_changed |= ensure_plugin_defaults(&mut settings, &tr_plugin);
                    if defaults_changed {
                        save = true;
                    }
                    if ui.components.is_none() && ui.component_busy.is_none() {
                        send_msgs.push(AppToMain::RefreshComponents);
                    }
                }
            }
            Act::ToggleMenu => ui.menu_open = !ui.menu_open,
            Act::ToggleHistory => {
                ui.history_open = !ui.history_open;
                ui.history_page = 0;
                ui.menu_open = false;
            }
            Act::ToggleHistoryScrim => ui.history_open = false,
            Act::HistoryPage(delta) => {
                let pages = snap.history.len().div_ceil(8).max(1) as i32;
                let next = (ui.history_page as i32 + delta).clamp(0, pages - 1);
                ui.history_page = next as usize;
            }
            Act::ClearHistory => send_msgs.push(AppToMain::ClearHistory),
            Act::ClearFiles => {
                ui.focused_file = None;
                ui.pending_file_click = None;
                send_msgs.push(AppToMain::ClearFiles);
            }
            Act::ClearCache => send_msgs.push(AppToMain::ClearCache),
            Act::RestoreHistory(id) => {
                ui.history_open = false;
                send_msgs.push(AppToMain::RestoreHistory { id });
            }
            Act::CloseBanner => ui.banner_dismissed = true,
            Act::CheckUpdate => send_msgs.push(AppToMain::CheckUpdate),
            Act::InstallUpdate => send_msgs.push(AppToMain::InstallUpdate),
            Act::DismissUpdate => send_msgs.push(AppToMain::DismissUpdate),
            Act::Quit => {
                send_msgs.push(AppToMain::Quit);
                quit = true;
            }
            Act::HideWindow => {
                hide_window(&ui);
                local_only = true;
            }
            Act::CopyEditor => {
                send_msgs.push(AppToMain::CopyText {
                    text: ui.editor_text.clone(),
                });
            }
            Act::CopyTranslation => {
                send_msgs.push(AppToMain::CopyText {
                    text: snap.translation.clone(),
                });
            }
            Act::Translate => {
                send_msgs.push(AppToMain::Translate {
                    text: ui.editor_text.clone(),
                    target: settings.language.translate_target.clone(),
                });
            }
            Act::CycleOcr(delta) => {
                let ids: Vec<String> = snap.ocr_plugins.iter().map(|p| p.id.clone()).collect();
                if !ids.is_empty() {
                    let cur = ids
                        .iter()
                        .position(|id| id == &settings.active_ocr_plugin)
                        .unwrap_or(0);
                    settings.active_ocr_plugin = ids[cycle_index(ids.len(), cur, delta)].clone();
                    let plugin = settings.active_ocr_plugin.clone();
                    ensure_plugin_defaults(&mut settings, &plugin);
                    save = true;
                }
            }
            Act::CycleTranslate(delta) => {
                let ids: Vec<String> = snap.translation_plugins.iter().map(|p| p.id.clone()).collect();
                if !ids.is_empty() {
                    let cur = ids
                        .iter()
                        .position(|id| id == &settings.active_translation_plugin)
                        .unwrap_or(0);
                    settings.active_translation_plugin =
                        ids[cycle_index(ids.len(), cur, delta)].clone();
                    let plugin = settings.active_translation_plugin.clone();
                    ensure_plugin_defaults(&mut settings, &plugin);
                    save = true;
                }
            }
            Act::CycleTarget(delta) => {
                const TARGETS: [&str; 10] = [
                    "中文", "英文", "日文", "韩文", "法文", "德文", "俄文", "西班牙文",
                    "葡萄牙文", "阿拉伯文",
                ];
                let cur = TARGETS
                    .iter()
                    .position(|t| *t == settings.language.translate_target)
                    .unwrap_or(0);
                settings.language.translate_target = TARGETS[cycle_index(10, cur, delta)].to_string();
                save = true;
            }
            Act::PickFiles => send_msgs.push(AppToMain::PickFiles),
            Act::RecognizeFile(i) => send_msgs.push(AppToMain::RecognizeFile { index: i }),
            Act::PreviewFile(i) => {
                ui.focused_file = Some(i);
                ui.pending_file_click = None;
                if let Some(path) = snap.files.get(i).cloned() {
                    preview_path = Some(path);
                }
            }
            Act::RemoveFile(i) => {
                ui.focused_file = None;
                send_msgs.push(AppToMain::RemoveFile { index: i });
            }
            Act::OpenPermissionSettings(kind) => {
                send_msgs.push(AppToMain::OpenPermissionSettings { kind });
            }
            Act::DismissPermission => {
                send_msgs.push(AppToMain::DismissPermission);
            }
            Act::RefreshComponents => {
                if ui.component_busy.is_none() {
                    send_msgs.push(AppToMain::RefreshComponents);
                }
            }
            Act::InstallComponent(id) => {
                if ui.component_busy.is_none() {
                    ui.component_busy = Some(id.to_string());
                    ui.component_msgs.remove(id);
                    ui.component_progress = Some((
                        "python".to_string(),
                        0,
                        "正在准备下载…".to_string(),
                    ));
                    let quant = if id == "translate" {
                        Some(selected_translate_quant(&settings))
                    } else {
                        None
                    };
                    send_msgs.push(AppToMain::InstallComponent {
                        component: id.to_string(),
                        quant,
                    });
                }
            }
            Act::RemoveComponent(id) => {
                if ui.component_busy.is_none() {
                    ui.component_busy = Some(id.to_string());
                    ui.component_msgs.remove(id);
                    ui.component_progress = None;
                    send_msgs.push(AppToMain::RemoveComponent {
                        component: id.to_string(),
                    });
                }
            }
            Act::CycleTranslateQuant => {
                let current = selected_translate_quant(&settings);
                let next = if current == "light" { "standard" } else { "light" };
                let entry = settings
                    .plugin_settings
                    .entry("hymt-translate".to_string())
                    .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert(
                        "quant".to_string(),
                        serde_json::Value::String(next.to_string()),
                    );
                }
                save = true;
            }
            Act::ToggleManualModel(plugin) => {
                let flag = ui.manual_model.entry(plugin).or_insert(false);
                *flag = !*flag;
            }
            Act::FetchModels(plugin) => {
                if ui.models_loading.is_none() {
                    if let Some(cfg) = plugin_list_config(&plugin) {
                        let api_key = setting_str(&settings, &plugin, "apiKey");
                        let key = if cfg.endpoint_key { "endpoint" } else { "baseUrl" };
                        let raw = setting_str(&settings, &plugin, key);
                        let base_url = if raw.trim().is_empty() {
                            cfg.default_base.to_string()
                        } else {
                            raw
                        };
                        ui.models_loading = Some(plugin.clone());
                        ui.models_errors.remove(&plugin);
                        send_msgs.push(AppToMain::ListModels {
                            plugin_id: plugin,
                            base_url,
                            api_key,
                            provider: cfg.provider.to_string(),
                        });
                    }
                }
            }
            Act::RecordShortcut(key) => {
                ui.edit = None;
                if ui.shortcut_recording.as_deref() == Some(key) {
                    ui.shortcut_recording = None;
                    ui.shortcut_capture_error = None;
                } else {
                    ui.shortcut_recording = Some(key.to_string());
                    ui.shortcut_capture_error = None;
                }
            }
            Act::ResetShortcut(key) => {
                let value = shortcut_default(key).to_string();
                match key {
                    "screenshot" => settings.shortcuts.screenshot = value,
                    "copy" => settings.shortcuts.copy = value,
                    _ => settings.shortcuts.translate = value,
                }
                save = true;
            }
            Act::DisableShortcut(key) => {
                match key {
                    "screenshot" => settings.shortcuts.screenshot.clear(),
                    "copy" => settings.shortcuts.copy.clear(),
                    _ => settings.shortcuts.translate.clear(),
                }
                save = true;
            }
            Act::CycleModel(plugin) => {
                let models = ui.models.get(&plugin).cloned().unwrap_or_default();
                let current = current_model(&settings, &plugin);
                let mut options: Vec<String> = Vec::new();
                if !current.is_empty() && !models.contains(&current) {
                    options.push(current.clone());
                }
                for m in models {
                    if !options.contains(&m) {
                        options.push(m);
                    }
                }
                if options.len() > 1 {
                    let cur_idx = options
                        .iter()
                        .position(|m| m == &current)
                        .unwrap_or(options.len() - 1);
                    let next = options[(cur_idx + 1) % options.len()].clone();
                    let entry = settings
                        .plugin_settings
                        .entry(plugin)
                        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("model".to_string(), serde_json::Value::String(next));
                    }
                    save = true;
                }
            }
            Act::StartShot(mode) => send_msgs.push(AppToMain::StartScreenshot {
                mode: mode.to_string(),
            }),
            Act::ShotAction(target, action) => send_msgs.push(AppToMain::ShotAction {
                target: target.to_string(),
                action: action.to_string(),
            }),
            Act::PreviewLong => {
                if let Some(lr) = &snap.long_result {
                    if !lr.path.is_empty() {
                        preview_actual_path = Some(lr.path.clone());
                    }
                }
            }
            Act::SetLongZoom(actual) => {
                ui.long_actual = actual;
                ui.long_scroll = (0.0, 0.0);
            }
            Act::ToggleAutoStart => {
                settings.startup.auto_start = !settings.startup.auto_start;
                save = true;
            }
            Act::ToggleAutoCopy => {
                settings.after_recognize.auto_copy = !settings.after_recognize.auto_copy;
                save = true;
            }
            Act::ToggleFirstLineIndent => {
                settings.style.first_line_indent = !settings.style.first_line_indent;
                save = true;
            }
            Act::ToggleTranslateRight => {
                settings.language.translate_layout = if settings.language.translate_layout == "右侧" {
                    "下方".to_string()
                } else {
                    "右侧".to_string()
                };
                save = true;
            }
            Act::ToggleHideMain => {
                settings.screenshot.hide_main_window = !settings.screenshot.hide_main_window;
                save = true;
            }
            Act::ToggleCharCount => {
                settings.config.word_count_mode = if settings.config.word_count_mode == "字符模式" {
                    "Word模式".to_string()
                } else {
                    "字符模式".to_string()
                };
                save = true;
            }
            Act::ToggleCloseToTray => {
                settings.quick_action.close_action =
                    if settings.quick_action.close_action == "最小化到托盘" {
                        "直接退出".to_string()
                    } else {
                        "最小化到托盘".to_string()
                    };
                save = true;
            }
            Act::ToggleTrayShow => {
                settings.quick_action.tray_click =
                    if settings.quick_action.tray_click == "显示窗口" {
                        "无操作".to_string()
                    } else {
                        "显示窗口".to_string()
                    };
                save = true;
            }
            Act::ToggleDockResident => {
                settings.quick_action.dock_icon =
                    if settings.quick_action.dock_icon != "隐藏" {
                        "隐藏".to_string()
                    } else {
                        "驻留".to_string()
                    };
                save = true;
            }
            Act::CycleFontSize => {
                const SIZES: [&str; 4] = ["小四", "小三", "四号", "五号"];
                let cur = SIZES
                    .iter()
                    .position(|s| *s == settings.style.font_size)
                    .unwrap_or(0);
                settings.style.font_size = SIZES[cycle_index(4, cur, 1)].to_string();
                save = true;
            }
            Act::CycleFontStyle => {
                const STYLES: [&str; 4] = ["新罗马", "宋体", "微软雅黑", "黑体"];
                let cur = STYLES
                    .iter()
                    .position(|s| *s == settings.style.font_style)
                    .unwrap_or(0);
                settings.style.font_style = STYLES[cycle_index(4, cur, 1)].to_string();
                save = true;
            }
            Act::CycleAlign => {
                const ALIGNS: [&str; 4] = ["左对齐", "居中", "右对齐", "两端对齐"];
                let cur = ALIGNS
                    .iter()
                    .position(|s| *s == settings.style.paragraph_align)
                    .unwrap_or(0);
                settings.style.paragraph_align = ALIGNS[cycle_index(4, cur, 1)].to_string();
                save = true;
            }
        }
        if save {
            if let Some(snap) = ui.snapshot.as_mut() {
                snap.settings = settings.clone();
            }
            send_msgs.push(AppToMain::SaveSettings { settings });
        }
        for msg in send_msgs {
            ui.send(&msg);
        }
        let _ = local_only;
    }
    let _ = &window;
    if quit {
        cx.quit();
    }
    if let Some(path) = preview_path {
        crate::viewer::open(cx, std::path::PathBuf::from(path));
    }
    if let Some(path) = preview_actual_path {
        crate::viewer::open_actual(cx, std::path::PathBuf::from(path));
    }
    notify(shared, cx);
}

fn hide_window(ui: &UiState) {
    if let Some(ptr) = ui.native_window {
        hide_native(ptr);
    }
}

fn commit_edit(shared: &Rc<RefCell<UiState>>) {
    let mut send_msg: Option<AppToMain> = None;
    {
        let mut ui = shared.borrow_mut();
        let Some(edit) = ui.edit.take() else {
            return;
        };
        match edit.field {
            Field::Editor => {
                ui.editor_text = edit.text;
            }
            Field::Shortcut(k) => {
                if let Some(snap) = ui.snapshot.as_mut() {
                    let value = edit.text.trim().to_string();
                    match k {
                        "screenshot" => snap.settings.shortcuts.screenshot = value,
                        "copy" => snap.settings.shortcuts.copy = value,
                        _ => snap.settings.shortcuts.translate = value,
                    }
                    let settings = snap.settings.clone();
                    send_msg = Some(AppToMain::SaveSettings { settings });
                }
            }
            Field::Plugin { plugin, key } => {
                if let Some(snap) = ui.snapshot.as_mut() {
                    let value = edit.text.trim().to_string();
                    let entry = snap
                        .settings
                        .plugin_settings
                        .entry(plugin.clone())
                        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert(key.to_string(), serde_json::Value::String(value));
                    }
                    if key == "apiKey" && !edit.text.trim().is_empty() {
                        if !snap.configured_keys.contains(&plugin) {
                            snap.configured_keys.push(plugin.clone());
                        }
                    }
                    let settings = snap.settings.clone();
                    send_msg = Some(AppToMain::SaveSettings { settings });
                }
            }
        }
        if let Some(msg) = send_msg {
            ui.send(&msg);
        }
    }
}

fn hit_test(widgets: &[Widget], pos: (f32, f32)) -> Option<usize> {
    for (i, w) in widgets.iter().enumerate().rev() {
        if matches!(w.kind, WKind::Label) {
            continue;
        }
        if pos.0 >= w.x && pos.1 >= w.y && pos.0 <= w.x + w.w && pos.1 <= w.y + w.h {
            return Some(i);
        }
    }
    None
}

struct MainView {
    shared: Rc<RefCell<UiState>>,
    focus: FocusHandle,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

const FILE_CLICK_DELAY_MS: u64 = 350;

fn schedule_file_recognize(
    shared: Rc<RefCell<UiState>>,
    index: usize,
    path: String,
    stamp: u64,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        smol::Timer::after(Duration::from_millis(FILE_CLICK_DELAY_MS)).await;
        let fire = {
            let mut ui = shared.borrow_mut();
            let same_file = ui
                .snapshot
                .as_ref()
                .and_then(|s| s.files.get(index))
                .map(|p| p == &path)
                .unwrap_or(false);
            if ui.pending_file_click == Some((index, stamp)) && same_file {
                ui.pending_file_click = None;
                ui.send(&AppToMain::RecognizeFile { index });
                true
            } else {
                false
            }
        };
        if fire {
            let _ = cx.update(|cx| notify(&shared, cx));
        }
    })
    .detach();
}

fn handle_down(
    shared: &Rc<RefCell<UiState>>,
    focus: &FocusHandle,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    if event.button != MouseButton::Left {
        return;
    }
    let pos = (event.position.x.as_f32(), event.position.y.as_f32());
    let widgets = {
        let ui = shared.borrow();
        build_widgets(&ui)
    };
    let hit = hit_test(&widgets, pos).map(|i| widgets[i].clone());
    let editing_same = {
        let ui = shared.borrow();
        match (&hit, &ui.edit) {
            (Some(w), Some(e)) => matches!(&w.kind, WKind::TextField(f) if *f == e.field),
            _ => false,
        }
    };
    if !editing_same {
        commit_edit(shared);
    }
    if let Some(w) = &hit {
        if matches!(w.kind, WKind::Splitter { .. }) && event.button == MouseButton::Left {
            shared.borrow_mut().dragging_split = true;
            return;
        }
    }
    if let Some(w) = hit {
        match w.kind {
            WKind::FileItem { index } => {
                let is_double = event.click_count >= 2;
                let path = {
                    let mut ui = shared.borrow_mut();
                    ui.focused_file = Some(index);
                    let path = ui
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.files.get(index).cloned());
                    if is_double || path.is_none() {
                        ui.pending_file_click = None;
                    } else {
                        ui.pending_file_click = Some((index, now_ms()));
                    }
                    path
                };
                if is_double {
                    dispatch(shared, Act::PreviewFile(index), window, cx);
                } else if let Some(path) = path {
                    let stamp = shared
                        .borrow()
                        .pending_file_click
                        .map(|(_, ts)| ts)
                        .unwrap_or(0);
                    schedule_file_recognize(shared.clone(), index, path, stamp, cx);
                    notify(shared, cx);
                }
                return;
            }
            WKind::Button { act, .. }
            | WKind::IconButton { act, .. }
            | WKind::Checkbox { act, .. }
            | WKind::Select { act }
            | WKind::Dropzone { act } => {
                dispatch(shared, act, window, cx);
            }
            WKind::TextField(field) => {
                let initial = {
                    let ui = shared.borrow();
                    match &field {
                        Field::Shortcut(k) => ui
                            .snapshot
                            .as_ref()
                            .map(|s| match *k {
                                "screenshot" => s.settings.shortcuts.screenshot.clone(),
                                "copy" => s.settings.shortcuts.copy.clone(),
                                _ => s.settings.shortcuts.translate.clone(),
                            })
                            .unwrap_or_default(),
                        Field::Plugin { plugin, key } => ui
                            .snapshot
                            .as_ref()
                            .map(|s| plugin_field_value(s, plugin, key))
                            .unwrap_or_default(),
                        Field::Editor => ui.editor_text.clone(),
                    }
                };
                {
                    let mut ui = shared.borrow_mut();
                    ui.shortcut_recording = None;
                    ui.shortcut_capture_error = None;
                    ui.edit = Some(EditState {
                        field,
                        text: initial,
                        marked: None,
                    });
                }
                window.focus(focus, cx);
            }
            WKind::Scrim(act) => dispatch(shared, act, window, cx),
            _ => {}
        }
        notify(shared, cx);
        return;
    }
    if pos.1 < 40.0 && !shared.borrow().menu_open {
        // 顶栏空白拖动（原生标题栏已存在，这里主要服务于内容区顶栏拖动）
        #[cfg(target_os = "windows")]
        {
            // GPUI 0.3.0 的 Windows 后端没有实现 start_window_move，这里手动跟踪拖动
            let drag = {
                let ui = shared.borrow();
                ui.native_window.and_then(|ptr| {
                    crate::native_window::cursor_pos().and_then(|(cx, cy)| {
                        crate::native_window::window_origin(ptr).map(|(wx, wy)| (cx, cy, wx, wy))
                    })
                })
            };
            if let Some(d) = drag {
                shared.borrow_mut().window_drag = Some(d);
            }
        }
        #[cfg(not(target_os = "windows"))]
        window.start_window_move();
    } else {
        shared.borrow_mut().menu_open = false;
        notify(shared, cx);
    }
}

fn handle_move(shared: &Rc<RefCell<UiState>>, event: &MouseMoveEvent, cx: &mut App) {
    #[cfg(target_os = "windows")]
    {
        let mut ui = shared.borrow_mut();
        if let Some((cx0, cy0, wx0, wy0)) = ui.window_drag {
            if let (Some((cur_x, cur_y)), Some(ptr)) =
                (crate::native_window::cursor_pos(), ui.native_window)
            {
                let nx = wx0 + (cur_x - cx0);
                let ny = wy0 + (cur_y - cy0);
                drop(ui);
                crate::native_window::move_window_to(ptr, nx, ny);
            }
            return;
        }
    }
    let (dragging, area) = {
        let ui = shared.borrow();
        (ui.dragging_split, ui.split_area)
    };
    if !dragging {
        return;
    }
    let Some((ax, ay, aw, ah, vertical)) = area else {
        return;
    };
    let pos = (event.position.x.as_f32(), event.position.y.as_f32());
    {
        let mut ui = shared.borrow_mut();
        let Some(snap) = ui.snapshot.as_mut() else {
            return;
        };
        let pct = if vertical {
            ((ax + aw - pos.0) / aw.max(1.0) * 100.0).clamp(15.0, 80.0)
        } else {
            ((ay + ah - pos.1) / ah.max(1.0) * 100.0).clamp(15.0, 80.0)
        };
        snap.settings.translate_split = ((pct as f64) * 10.0).round() / 10.0;
    }
    notify(shared, cx);
}

fn handle_up(shared: &Rc<RefCell<UiState>>, cx: &mut App) {
    let was = {
        let mut ui = shared.borrow_mut();
        ui.window_drag = None;
        let was = ui.dragging_split;
        ui.dragging_split = false;
        if was {
            if let Some(snap) = &ui.snapshot {
                ui.send(&AppToMain::SaveSettings {
                    settings: snap.settings.clone(),
                });
            }
        }
        was
    };
    if was {
        notify(shared, cx);
    }
}

fn handle_shortcut_recording_key(
    shared: &Rc<RefCell<UiState>>,
    action_key: &str,
    event: &KeyDownEvent,
    cx: &mut App,
) {
    let key = event.keystroke.key.to_ascii_lowercase();
    if key == "escape" || key == "esc" {
        let mut ui = shared.borrow_mut();
        ui.shortcut_recording = None;
        ui.shortcut_capture_error = None;
        drop(ui);
        notify(shared, cx);
        return;
    }
    if is_modifier_only_key(&key) {
        return;
    }
    match shortcut_from_keystroke(&event.keystroke) {
        Err(err) => {
            shared.borrow_mut().shortcut_capture_error = Some(err);
            notify(shared, cx);
        }
        Ok(combo) => {
            let mut send = None;
            {
                let mut ui = shared.borrow_mut();
                ui.shortcut_recording = None;
                ui.shortcut_capture_error = None;
                if let Some(snap) = ui.snapshot.as_mut() {
                    match action_key {
                        "screenshot" => snap.settings.shortcuts.screenshot = combo,
                        "copy" => snap.settings.shortcuts.copy = combo,
                        _ => snap.settings.shortcuts.translate = combo,
                    }
                    send = Some(AppToMain::SaveSettings {
                        settings: snap.settings.clone(),
                    });
                }
                if let Some(msg) = send {
                    ui.send(&msg);
                }
            }
            notify(shared, cx);
        }
    }
}

fn handle_key(shared: &Rc<RefCell<UiState>>, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    let key = event.keystroke.key.to_ascii_lowercase();
    if let Some(action_key) = shared.borrow().shortcut_recording.clone() {
        handle_shortcut_recording_key(shared, &action_key, event, cx);
        return;
    }
    let (marked, is_editor, has_edit) = {
        let ui = shared.borrow();
        let marked = ui.edit.as_ref().map(|e| e.marked.is_some()).unwrap_or(false);
        let is_editor = ui.edit.as_ref().map(|e| e.field == Field::Editor).unwrap_or(false);
        (marked, is_editor, ui.edit.is_some())
    };
    if has_edit {
        if marked {
            return;
        }
        match key.as_str() {
            "escape" | "esc" => commit_edit(shared),
            "enter" => {
                if is_editor {
                    if let Some(edit) = shared.borrow_mut().edit.as_mut() {
                        edit.text.push('\n');
                    }
                } else {
                    commit_edit(shared);
                }
            }
            "backspace" | "delete" => {
                if let Some(edit) = shared.borrow_mut().edit.as_mut() {
                    edit.text.pop();
                }
            }
            _ => {}
        }
        notify(shared, cx);
        return;
    }
    let file_nav = {
        let ui = shared.borrow();
        if ui.tab == Tab::File && !ui.menu_open && !ui.history_open {
            match key.as_str() {
                "enter" | "return" => ui
                    .focused_file
                    .filter(|i| *i < ui.snapshot.as_ref().map(|s| s.files.len()).unwrap_or(0))
                    .map(FileNav::Preview),
                "up" | "down" | "tab" => {
                    let len = ui.snapshot.as_ref().map(|s| s.files.len()).unwrap_or(0);
                    if len > 0 {
                        Some(FileNav::Move {
                            len,
                            cur: ui.focused_file,
                            delta: if key == "up" || (key == "tab" && event.keystroke.modifiers.shift) {
                                -1
                            } else {
                                1
                            },
                        })
                    } else {
                        None
                    }
                }
                _ => None,
            }
        } else {
            None
        }
    };
    match file_nav {
        Some(FileNav::Preview(index)) => {
            dispatch(shared, Act::PreviewFile(index), window, cx);
            return;
        }
        Some(FileNav::Move { len, cur, delta }) => {
            let next = match cur {
                Some(i) => (i as i32 + delta).rem_euclid(len as i32) as usize,
                None if delta < 0 => len - 1,
                None => 0,
            };
            shared.borrow_mut().focused_file = Some(next);
            notify(shared, cx);
            return;
        }
        None => {}
    }
    if key == "escape" || key == "esc" {
        {
            let mut ui = shared.borrow_mut();
            ui.menu_open = false;
            ui.history_open = false;
            ui.focused_file = None;
        }
        notify(shared, cx);
    }
}

enum FileNav {
    Preview(usize),
    Move { len: usize, cur: Option<usize>, delta: i32 },
}

fn register_listeners(window: &mut Window, shared: &Rc<RefCell<UiState>>, focus: &FocusHandle) {
    let shared_down = shared.clone();
    let focus_down = focus.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        window.focus(&focus_down, cx);
        handle_down(&shared_down, &focus_down, event, window, cx);
    });
    let shared_move = shared.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        handle_move(&shared_move, event, cx);
    });
    let shared_up = shared.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        handle_up(&shared_up, cx);
    });
    let shared_key = shared.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        handle_key(&shared_key, event, window, cx);
    });
    let shared_scroll = shared.clone();
    window.on_mouse_event(move |event: &ScrollEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        let (dx, dy) = match event.delta {
            ScrollDelta::Pixels(p) => (p.x.as_f32(), p.y.as_f32()),
            ScrollDelta::Lines(p) => (p.x * 20.0, p.y * 20.0),
        };
        let pointer = (event.position.x.as_f32(), event.position.y.as_f32());
        let changed = {
            let mut ui = shared_scroll.borrow_mut();
            if ui.tab == Tab::Settings {
                let next = (ui.settings_scroll - dy).clamp(0.0, ui.settings_max_scroll);
                let changed = (next - ui.settings_scroll).abs() > 0.01;
                ui.settings_scroll = next;
                changed
            } else if ui.tab == Tab::Snipaste {
                let (bx, by, bw, bh) = ui.long_view_box.get();
                let inside = bx > 0.0
                    && pointer.0 >= bx
                    && pointer.0 <= bx + bw
                    && pointer.1 >= by
                    && pointer.1 <= by + bh;
                if inside {
                    let (dw, dh, iw, ih) = ui.long_view_content.get();
                    let max_x = (dw - iw).max(0.0);
                    let max_y = (dh - ih).max(0.0);
                    let (mut ddx, mut ddy) = (dx, dy);
                    if event.modifiers.shift {
                        ddx += ddy;
                        ddy = 0.0;
                    }
                    let nx = (ui.long_scroll.0 - ddx).clamp(0.0, max_x);
                    let ny = (ui.long_scroll.1 - ddy).clamp(0.0, max_y);
                    let changed = (nx - ui.long_scroll.0).abs() > 0.01
                        || (ny - ui.long_scroll.1).abs() > 0.01;
                    ui.long_scroll = (nx, ny);
                    changed
                } else {
                    false
                }
            } else {
                false
            }
        };
        if changed {
            notify(&shared_scroll, cx);
        }
    });
}

fn tone_color(tone: TextTone) -> gpui::Rgba {
    match tone {
        TextTone::Normal => rgb(0x1C1C1E),
        TextTone::Muted => rgb(0x8E8E93),
        TextTone::Gray2 => rgb(0xAEAEB2),
        TextTone::Error => rgb(0xFF3B30),
        TextTone::Ok => rgb(0x34C759),
        TextTone::Blue => rgb(0x007AFF),
        TextTone::Orange => rgb(0xC77700),
        TextTone::BannerBlue => rgb(0x0B57D0),
        TextTone::BannerRed => rgb(0xB3261E),
        TextTone::White => rgb(0xFFFFFF),
    }
}

fn editor_font_size(settings: &MainSettings) -> f32 {
    match settings.style.font_size.as_str() {
        "小三" => 19.0,
        "四号" => 18.0,
        "五号" => 14.0,
        _ => 16.0,
    }
}

fn button_colors(style: BtnStyle) -> (Option<Rgba>, Rgba, f32, bool, bool, Option<(Rgba, f32)>) {
    // (bg, fg, radius, bold, centered, border)
    match style {
        BtnStyle::Primary => (Some(rgb(0x007AFF)), rgb(0xFFFFFF), 12.0, true, true, None),
        BtnStyle::Success => (Some(rgb(0x34C759)), rgb(0xFFFFFF), 12.0, true, true, None),
        BtnStyle::Danger => (Some(rgb(0xFF3B30)), rgb(0xFFFFFF), 12.0, false, true, None),
        BtnStyle::Secondary => (Some(rgb(0xE5E5EA)), rgb(0x1C1C1E), 8.0, false, true, None),
        BtnStyle::Accent => (Some(rgba(0x007AFF1F)), rgb(0x007AFF), 8.0, true, true, None),
        BtnStyle::Action => (Some(rgb(0xFFFFFF)), rgb(0x007AFF), 6.0, false, true, Some((rgb(0xD1D1D6), 1.0))),
        BtnStyle::Link => (None, rgb(0x007AFF), 6.0, false, true, None),
        BtnStyle::LinkDanger => (None, rgb(0xFF3B30), 6.0, false, true, None),
        BtnStyle::Ghost => (None, rgb(0x007AFF), 6.0, false, true, None),
        BtnStyle::MenuGlyph => (None, rgb(0x8E8E93), 6.0, false, true, None),
        BtnStyle::MenuItem => (None, rgb(0x1C1C1E), 8.0, false, false, None),
        BtnStyle::MenuDanger => (None, rgb(0xFF3B30), 8.0, false, false, None),
        BtnStyle::SidebarActive => (Some(rgba(0x007AFF1F)), rgb(0x007AFF), 8.0, true, false, None),
        BtnStyle::SidebarIdle => (None, rgb(0x1C1C1E), 8.0, false, false, None),
        BtnStyle::BannerAction => (Some(rgb(0x0B57D0)), rgb(0xFFFFFF), 8.0, true, true, None),
        BtnStyle::BannerDanger => (Some(rgb(0xB3261E)), rgb(0xFFFFFF), 8.0, false, true, None),
        BtnStyle::BannerGhost => (None, rgb(0x8E8E93), 8.0, false, true, None),
        BtnStyle::HistoryItem => (None, rgb(0x000000), 0.0, false, true, None),
        BtnStyle::BackLink => (None, rgb(0x007AFF), 6.0, false, false, None),
        BtnStyle::ListItem => (None, rgb(0x1C1C1E), 6.0, false, false, None),
        BtnStyle::Badge => (Some(rgb(0xE8F0FE)), rgb(0x007AFF), 6.0, false, true, None),
    }
}

fn render_widget(w: &Widget, logo: Option<std::sync::Arc<RenderImage>>, editor_font: f32) -> gpui::AnyElement {
    match &w.kind {
        WKind::Panel { bg, border, radius } => {
            let mut el = div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .bg(*bg);
            if *radius > 0.0 {
                el = el.rounded(px(*radius));
            }
            if let Some((c, _)) = border {
                el = el.border_1().border_color(*c);
            }
            el.into_any_element()
        }
        WKind::Label => {
            let mut el = div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .text_size(px(w.font_size))
                .text_color(tone_color(w.tone))
                .whitespace_normal()
                .child(w.label.clone());
            if w.bold {
                el = el.font_weight(gpui::FontWeight::SEMIBOLD);
            }
            if w.center {
                el = el.text_align(gpui::TextAlign::Center);
            }
            el.into_any_element()
        }
        WKind::IconButton { icon, size, active, .. } => {
            let color = if *active { rgb(0x007AFF) } else { rgb(0x8E8E93) };
            let mut el = div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center();
            if *active {
                el = el.bg(rgba(0x007AFF1F));
            }
            el.child(icons::icon(icon, *size, color)).into_any_element()
        }
        WKind::Button { style, icon, .. } => {
            let (bg, fg, radius, bold, centered, border) = button_colors(*style);
            if matches!(style, BtnStyle::HistoryItem) {
                return div()
                    .absolute()
                    .left(px(w.x))
                    .top(px(w.y))
                    .w(px(w.w))
                    .h(px(w.h))
                    .into_any_element();
            }
            let mut el = div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .rounded(px(radius))
                .flex()
                .items_center()
                .text_color(fg);
            if let Some(bg) = bg {
                el = el.bg(bg);
            }
            if let Some((bc, _)) = border {
                el = el.border_1().border_color(bc);
            }
            if centered {
                el = el.justify_center();
            } else {
                el = el.px(px(if matches!(style, BtnStyle::ListItem) { 8.0 } else { 12.0 }));
            }
            if bold {
                el = el.font_weight(gpui::FontWeight::SEMIBOLD);
            }
            let fs = match style {
                BtnStyle::Primary => 15.0,
                BtnStyle::SidebarActive | BtnStyle::SidebarIdle | BtnStyle::BackLink | BtnStyle::MenuItem | BtnStyle::MenuDanger => 13.0,
                BtnStyle::Badge => 10.0,
                _ => 12.0,
            };
            el = el.text_size(px(fs));
            if let Some(icon) = icon {
                el = el.gap_1().child(icons::icon(icon, 14.0, fg));
            }
            if !w.label.is_empty() {
                el = el.child(w.label.clone());
            }
            el.into_any_element()
        }
        WKind::Checkbox { checked, .. } => {
            let mut bx = div()
                .w(px(18.0))
                .h(px(18.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center();
            if *checked {
                bx = bx.bg(rgb(0x007AFF)).child(icons::icon("check", 12.0, rgb(0xFFFFFF)));
            } else {
                bx = bx.bg(rgb(0xFFFFFF)).border_1().border_color(rgb(0xD1D1D6));
            }
            div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .flex()
                .items_center()
                .gap_2()
                .child(bx)
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(rgb(0x1C1C1E))
                        .child(w.label.clone()),
                )
                .into_any_element()
        }
        WKind::Select { .. } => div()
            .absolute()
            .left(px(w.x))
            .top(px(w.y))
            .w(px(w.w))
            .h(px(w.h))
            .bg(rgb(0xFFFFFF))
            .rounded(px(12.0))
            .border_1()
            .border_color(rgb(0xD1D1D6))
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(rgb(0x1C1C1E))
                    .child(w.value.clone()),
            )
            .child(div().text_size(px(11.0)).text_color(rgb(0x8E8E93)).child("▾"))
            .into_any_element(),
        WKind::Dropzone { .. } => div()
            .absolute()
            .left(px(w.x))
            .top(px(w.y))
            .w(px(w.w))
            .h(px(w.h))
            .bg(rgb(0xF2F2F7))
            .rounded(px(12.0))
            .border_1()
            .border_color(rgb(0xD1D1D6))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .child(icons::icon("upload", 24.0, rgb(0xAEAEB2)))
            .child(div().text_size(px(12.0)).text_color(rgb(0x636366)).child("点击选择图片文件"))
            .child(div().text_size(px(10.0)).text_color(rgb(0xAEAEB2)).child("支持拖拽或点击选择"))
            .into_any_element(),
        WKind::Scrim(_) => div()
            .absolute()
            .left(px(w.x))
            .top(px(w.y))
            .w(px(w.w))
            .h(px(w.h))
            .bg(rgba(0x00000080))
            .into_any_element(),
        WKind::Splitter { vertical, dragging, .. } => {
            let bg = if *dragging { rgb(0x007AFF) } else { rgb(0xE5E5EA) };
            let pill = if *dragging { rgb(0xFFFFFF) } else { rgb(0xC7C7CC) };
            let (pw, ph) = if *vertical { (2.0, 20.0) } else { (20.0, 2.0) };
            div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(pw)).h(px(ph)).rounded(px(2.0)).bg(pill))
                .into_any_element()
        }
        WKind::TextField(field) => {
            if *field == Field::Editor {
                let color = if w.active && !w.editing { rgb(0xAEAEB2) } else { rgb(0x1C1C1E) };
                return div()
                    .absolute()
                    .left(px(w.x))
                    .top(px(w.y))
                    .w(px(w.w))
                    .h(px(w.h))
                    .text_size(px(editor_font))
                    .text_color(color)
                    .line_height(px(editor_font * 1.8))
                    .whitespace_normal()
                    .child(w.value.clone())
                    .into_any_element();
            }
            let border = if w.editing { rgb(0x007AFF) } else { rgb(0xD1D1D6) };
            let color = if w.active && !w.editing { rgb(0xAEAEB2) } else { rgb(0x1C1C1E) };
            div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .bg(rgb(0xFFFFFF))
                .rounded(px(8.0))
                .border_1()
                .border_color(border)
                .px(px(10.0))
                .py(px(6.0))
                .text_size(px(12.0))
                .text_color(color)
                .child(w.value.clone())
                .into_any_element()
        }
        WKind::ReadonlyText => div()
            .absolute()
            .left(px(w.x))
            .top(px(w.y))
            .w(px(w.w))
            .h(px(w.h))
            .text_size(px(13.0))
            .text_color(if w.active { rgb(0xAEAEB2) } else { rgb(0x1C1C1E) })
            .line_height(px(13.0 * 1.8))
            .whitespace_normal()
            .child(w.value.clone())
            .into_any_element(),
        WKind::Logo { .. } => {
            let image = logo;
            div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .child(
                    canvas(
                        move |bounds, _window, _cx| bounds,
                        move |bounds, _prepaint, window, _cx| {
                            if let Some(img) = image.clone() {
                                let _ = window.paint_image(bounds, bounds, Corners::default(), img, 0, false);
                            }
                        },
                    )
                    .size_full(),
                )
                .into_any_element()
        }
        WKind::FileItem { .. } => {
            let (_, fg, radius, _, _, _) = button_colors(BtnStyle::ListItem);
            let mut el = div()
                .absolute()
                .left(px(w.x))
                .top(px(w.y))
                .w(px(w.w))
                .h(px(w.h))
                .rounded(px(radius))
                .flex()
                .items_center()
                .px(px(8.0))
                .text_size(px(12.0))
                .text_color(fg)
                .child(w.label.clone());
            if w.active {
                el = el
                    .bg(rgba(0x007AFF14))
                    .border_1()
                    .border_color(rgb(0x007AFF));
            }
            el.into_any_element()
        }
        WKind::Preview { image, disp_w, disp_h, off_x, off_y } => div()
            .absolute()
            .left(px(w.x))
            .top(px(w.y))
            .w(px(w.w))
            .h(px(w.h))
            .overflow_hidden()
            .rounded(px(8.0))
            .bg(rgb(0xF7F8FB))
            .border_1()
            .border_color(rgb(0xE5E5EA))
            .child(
                gpui::img(image.clone())
                    .absolute()
                    .left(px(*off_x))
                    .top(px(*off_y))
                    .w(px(*disp_w))
                    .h(px(*disp_h)),
            )
            .into_any_element(),
        WKind::Spinner => div()
            .absolute()
            .left(px(w.x))
            .top(px(w.y))
            .w(px(w.w))
            .h(px(w.h))
            .flex()
            .items_center()
            .justify_center()
            .child(div().text_size(px(13.0)).text_color(rgb(0x8E8E93)).child("◌ 识别中..."))
            .into_any_element(),
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shared = self.shared.clone();
        let shared_input = shared.clone();
        let this = cx.entity();
        let focus = self.focus.clone();
        let focus_paint = focus.clone();
        let canvas_el = canvas(
            move |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, window, cx| {
                register_listeners(window, &shared_input, &focus_paint);
                window.handle_input(
                    &focus_paint,
                    ElementInputHandler::new(bounds, this.clone()),
                    cx,
                );
            },
        )
        .size_full();

        let vp = window.viewport_size();
        let vp_w = vp.width.as_f32().max(320.0);
        let vp_h = vp.height.as_f32().max(260.0);
        let scale_factor = window.scale_factor();
        {
            let mut ui = shared.borrow_mut();
            if (ui.win_w - vp_w).abs() > 0.5 || (ui.win_h - vp_h).abs() > 0.5 {
                ui.win_w = vp_w;
                ui.win_h = vp_h;
            }
            if (ui.dpi - scale_factor).abs() > 0.01 {
                ui.dpi = scale_factor;
            }
        }
        let (widgets, logo, editor_font, tab, scroll) = {
            let ui = shared.borrow();
            let font = ui.snapshot.as_ref().map(|s| editor_font_size(&s.settings)).unwrap_or(16.0);
            (build_widgets(&ui), ui.logo.clone(), font, ui.tab, ui.settings_scroll)
        };
        let mut split_info = None;
        let mut max_bottom = 0.0f32;
        for w in &widgets {
            if let WKind::Splitter { vertical, area, .. } = &w.kind {
                split_info = Some((area.0, area.1, area.2, area.3, *vertical));
            }
            if tab == Tab::Settings && w.y > 90.0 && w.x > 215.0 {
                max_bottom = max_bottom.max(w.y + w.h);
            }
        }
        {
            let mut ui = shared.borrow_mut();
            ui.split_area = split_info;
            if tab == Tab::Settings {
                let total = max_bottom + scroll;
                ui.settings_max_scroll = (total - ui.win_h + 10.0).max(0.0);
                ui.settings_scroll = ui.settings_scroll.clamp(0.0, ui.settings_max_scroll);
            }
        }
        let mut root = div()
            .size_full()
            .relative()
            .bg(rgb(0xFFFFFF))
            .text_color(rgb(0x1C1C1E))
            .child(canvas_el);
        for w in &widgets {
            root = root.child(render_widget(w, logo.clone(), editor_font));
        }
        let shared_drop = shared.clone();
        let root = root.on_drop::<gpui::ExternalPaths>(move |paths, _window, _cx| {
            let on_file_tab = {
                let ui = shared_drop.borrow();
                ui.tab == Tab::File
            };
            if !on_file_tab {
                return;
            }
            let paths: Vec<String> = paths
                .paths()
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            if paths.is_empty() {
                return;
            }
            let mut ui = shared_drop.borrow_mut();
            ui.edit = None;
            ui.pending_file_click = None;
            ui.send(&AppToMain::AddFiles { paths });
        });
        let _ = &mut **cx;
        root
    }
}

impl EntityInputHandler for MainView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let ui = self.shared.borrow();
        let edit = ui.edit.as_ref()?;
        let total = edit.text.encode_utf16().count();
        let s = toolbar::utf16_to_byte(&edit.text, range.start.min(total));
        let e = toolbar::utf16_to_byte(&edit.text, range.end.min(total)).max(s);
        Some(edit.text[s..e].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let ui = self.shared.borrow();
        let edit = ui.edit.as_ref()?;
        let len = edit.text.encode_utf16().count();
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let ui = self.shared.borrow();
        ui.edit.as_ref()?.marked.clone()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.shared.borrow_mut().edit.as_mut() {
            edit.marked = None;
        }
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.shared.borrow_mut().edit.as_mut() {
            let mut tmp = TextEdit::new((0.0, 0.0), 1.0, crate::annotate::Style::default(), None);
            tmp.text = std::mem::take(&mut edit.text);
            tmp.marked = edit.marked.take();
            tmp.selection_anchor = tmp.utf16_len();
            tmp.cursor = tmp.selection_anchor;
            toolbar::text_replace(&mut tmp, range_utf16, text, None);
            edit.text = tmp.text;
            edit.marked = tmp.marked;
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(edit) = self.shared.borrow_mut().edit.as_mut() {
            let mut tmp = TextEdit::new((0.0, 0.0), 1.0, crate::annotate::Style::default(), None);
            tmp.text = std::mem::take(&mut edit.text);
            tmp.marked = edit.marked.take();
            tmp.selection_anchor = tmp.utf16_len();
            tmp.cursor = tmp.selection_anchor;
            toolbar::text_replace(&mut tmp, range_utf16, new_text, new_selected_range);
            edit.text = tmp.text;
            edit.marked = tmp.marked;
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<gpui::Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<gpui::Pixels>> {
        Some(Bounds {
            origin: element_bounds.origin + point(px(64.0), px(120.0)),
            size: size(px(2.0), px(18.0)),
        })
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<gpui::Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(target_os = "macos")]
type NativeWindow = *mut objc2::runtime::AnyObject;
#[cfg(target_os = "windows")]
type NativeWindow = usize;
#[cfg(target_os = "linux")]
type NativeWindow = u64;

fn native_window_of(window: &Window) -> Option<NativeWindow> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(appkit) => {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;
            let ns_view = appkit.ns_view.as_ptr() as *mut AnyObject;
            // SAFETY: ns_view 由 GPUI 窗口持有，window 存活期间有效
            unsafe {
                let ns_window: *mut AnyObject = msg_send![ns_view, window];
                if ns_window.is_null() {
                    None
                } else {
                    Some(ns_window)
                }
            }
        }
        #[cfg(target_os = "windows")]
        RawWindowHandle::Win32(win) => Some(win.hwnd.get() as usize),
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xlib(xlib) => Some(xlib.window as u64),
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xcb(xcb) => Some(xcb.window.get() as u64),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
mod win_native {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attr: u32,
            pv: *const c_void,
            cb: u32,
        ) -> i32;
        fn DwmFlush() -> i32;
    }
    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const DWMWA_CLOAK: u32 = 13;

    fn set_cloak(hwnd: *mut c_void, cloaked: bool) {
        let val: i32 = if cloaked { 1 } else { 0 };
        // SAFETY: hwnd 来自当前进程存活窗口；BOOL 为 4 字节
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                &val as *const i32 as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
    pub fn hide(hwnd: usize) {
        let hwnd = hwnd as *mut c_void;
        // SAFETY: hwnd 来自当前进程存活窗口
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
    pub fn hide_for_capture(hwnd: usize) {
        let hwnd = hwnd as *mut c_void;
        set_cloak(hwnd, true);
        // SAFETY: hwnd 来自当前进程存活窗口
        unsafe {
            let _ = DwmFlush();
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = DwmFlush();
        }
    }
    pub fn restore(hwnd: usize) {
        let hwnd = hwnd as *mut c_void;
        set_cloak(hwnd, false);
        // SAFETY: hwnd 来自当前进程存活窗口
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = DwmFlush();
        }
    }
}

#[cfg(target_os = "linux")]
fn x11_with_window(id: u64, f: impl FnOnce(&x11rb::rust_connection::RustConnection, u32)) {
    if id == 0 {
        return;
    }
    use x11rb::connection::Connection;
    if let Ok((conn, _)) = x11rb::connect(None) {
        f(&conn, id as u32);
        let _ = conn.flush();
    }
}

fn configure_native_main(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::{AnyObject, Bool};
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setLevel: 0i64];
            let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![ptr, setOpaque: Bool::YES];
            let _: () = msg_send![ptr, setHasShadow: Bool::YES];
            let _: () = msg_send![ptr, setSharingType: 1usize];
            let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ptr;
    }
}

fn hide_native(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win_native::hide(ptr);
    #[cfg(target_os = "linux")]
    {
        use x11rb::protocol::xproto::ConnectionExt;
        x11_with_window(ptr, |conn, win| {
            let _ = conn.unmap_window(win);
        });
    }
}

fn native_hide_for_capture(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setSharingType: 0usize];
            let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win_native::hide_for_capture(ptr);
    #[cfg(target_os = "linux")]
    {
        use x11rb::protocol::xproto::ConnectionExt;
        x11_with_window(ptr, |conn, win| {
            let _ = conn.unmap_window(win);
        });
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn native_set_sharing(ptr: NativeWindow, readonly: bool) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setSharingType: if readonly { 1usize } else { 0usize }];
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ptr, readonly);
    }
}

fn native_restore(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setSharingType: 1usize];
            let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win_native::restore(ptr);
    #[cfg(target_os = "linux")]
    {
        use x11rb::protocol::xproto::{ConnectionExt, InputFocus};
        x11_with_window(ptr, |conn, win| {
            let _ = conn.map_window(win);
            let _ = conn.set_input_focus(InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME);
        });
    }
}

enum Incoming {
    Msg(MainToApp),
    Closed,
}

pub fn run() {
    let logo = {
        let bytes = include_bytes!("../../icons/128x128.png");
        image::load_from_memory(bytes).ok().and_then(|img| {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            let mut raw = rgba.into_raw();
            for px in raw.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            image::RgbaImage::from_raw(w, h, raw).map(|buf| {
                std::sync::Arc::new(RenderImage::new(smallvec::SmallVec::from_vec(vec![
                    image::Frame::new(buf),
                ])))
            })
        })
    };
    let state = Rc::new(RefCell::new(UiState {
        snapshot: None,
        tab: Tab::Screenshot,
        prev_tab: Tab::Screenshot,
        settings_page: SettingsPage::General,
        history_open: false,
        history_page: 0,
        menu_open: false,
        editor_text: String::new(),
        seen_result_rev: 0,
        edit: None,
        dragging_split: false,
        window_drag: None,
        banner_seen: None,
        banner_dismissed: false,
        components: None,
        components_error: None,
        component_busy: None,
        component_progress: None,
        component_msgs: HashMap::new(),
        models: HashMap::new(),
        models_errors: HashMap::new(),
        models_loading: None,
        manual_model: HashMap::new(),
        shortcut_recording: None,
        shortcut_capture_error: None,
        focused_file: None,
        pending_file_click: None,
        writer: Mutex::new(BufWriter::new(std::io::stdout())),
        view: None,
        win_w: WIN_W,
        win_h: WIN_H,
        settings_scroll: 0.0,
        settings_max_scroll: 0.0,
        split_area: None,
        logo,
        native_window: None,
        long_preview: None,
        long_preview_path: String::new(),
        long_actual: false,
        long_scroll: (0.0, 0.0),
        dpi: 1.0,
        long_view_box: Cell::new((0.0, 0.0, 0.0, 0.0)),
        long_view_content: Cell::new((0.0, 0.0, 0.0, 0.0)),
    }));
    let (tx, rx) = smol::channel::unbounded::<Incoming>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        loop {
            match read_msg::<MainToApp>(&mut reader) {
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
        cx.spawn(async move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(120.0), px(80.0)),
                    size: size(px(WIN_W), px(WIN_H)),
                })),
                titlebar: Some(TitlebarOptions {
                    title: Some("须臾OCR".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                window_decorations: Some(WindowDecorations::Server),
                focus: true,
                show: true,
                kind: WindowKind::Normal,
                is_movable: true,
                app_owns_titlebar_drag: false,
                is_resizable: true,
                is_minimizable: false,
                window_min_size: Some(size(px(500.0), px(400.0))),
                ..Default::default()
            };
            let state_window = state.clone();
            let opened = cx
                .open_window(options, move |window, cx| {
                    let view = cx.new(|cx| MainView {
                        shared: state_window.clone(),
                        focus: cx.focus_handle(),
                    });
                    state_window.borrow_mut().view = Some(view.clone());
                    let fh = view.read(cx).focus.clone();
                    window.focus(&fh, cx);
                    if let Some(ptr) = native_window_of(window) {
                        state_window.borrow_mut().native_window = Some(ptr);
                        configure_native_main(ptr);
                    }
                    let st_close = state_window.clone();
                    window.on_window_should_close(cx, move |_window, _cx| {
                        let (close_to_tray, ptr) = {
                            let s = st_close.borrow();
                            let to_tray = s
                                .snapshot
                                .as_ref()
                                .map(|x| x.settings.quick_action.close_action != "直接退出")
                                .unwrap_or(true);
                            (to_tray, s.native_window)
                        };
                        if close_to_tray {
                            if let Some(ptr) = ptr {
                                hide_native(ptr);
                            }
                            false
                        } else {
                            st_close.borrow().send(&AppToMain::Quit);
                            true
                        }
                    });
                    view
                })
                .await;
            if opened.is_err() {
                return;
            }
            state.borrow().send(&AppToMain::Ready);
            while let Ok(incoming) = rx.recv().await {
                let closed = matches!(incoming, Incoming::Closed);
                let st = state.clone();
                cx.update(move |cx| match incoming {
                    Incoming::Msg(msg) => match msg {
                        MainToApp::Snapshot { snapshot } => {
                            {
                                let mut ui = st.borrow_mut();
                                ui.apply_snapshot(snapshot);
                            }
                            let view = { st.borrow().view.clone() };
                            if let Some(view) = view {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToApp::HideForCapture { seq } => {
                            let s = st.borrow();
                            if let Some(ptr) = s.native_window {
                                native_hide_for_capture(ptr);
                            }
                            s.send(&AppToMain::HiddenAck { seq });
                        }
                        MainToApp::SetSharing { readonly } => {
                            let s = st.borrow();
                            if let Some(ptr) = s.native_window {
                                native_set_sharing(ptr, readonly);
                            }
                            let _ = readonly;
                        }
                        MainToApp::Shortcut { action } => {
                            let (text, target) = {
                                let s = st.borrow();
                                (
                                    s.editor_text.clone(),
                                    s.snapshot
                                        .as_ref()
                                        .map(|x| x.settings.language.translate_target.clone())
                                        .unwrap_or_default(),
                                )
                            };
                            let s = st.borrow();
                            match action.as_str() {
                                "copy" => {
                                    s.send(&AppToMain::CopyText { text });
                                }
                                "translate" => {
                                    s.send(&AppToMain::Translate { text, target });
                                }
                                _ => {}
                            }
                        }
                        MainToApp::RestoreWindow => {
                            let s = st.borrow();
                            if let Some(ptr) = s.native_window {
                                native_restore(ptr);
                            }
                            if let Some(view) = s.view.clone() {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToApp::Components { status, error } => {
                            {
                                let mut ui = st.borrow_mut();
                                ui.components = status;
                                ui.components_error = error;
                            }
                            let view = st.borrow().view.clone();
                            if let Some(view) = view {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToApp::ComponentProgress {
                            stage,
                            percent,
                            detail,
                        } => {
                            {
                                let mut ui = st.borrow_mut();
                                ui.component_progress = Some((stage, percent, detail));
                            }
                            let view = st.borrow().view.clone();
                            if let Some(view) = view {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToApp::ComponentDone {
                            component,
                            ok: _,
                            message,
                        } => {
                            {
                                let mut ui = st.borrow_mut();
                                ui.component_busy = None;
                                ui.component_progress = None;
                                ui.component_msgs.insert(component, message);
                            }
                            let view = st.borrow().view.clone();
                            if let Some(view) = view {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToApp::Models {
                            plugin_id,
                            models,
                            error,
                        } => {
                            {
                                let mut ui = st.borrow_mut();
                                if ui.models_loading.as_deref() == Some(plugin_id.as_str()) {
                                    ui.models_loading = None;
                                }
                                match (models, error) {
                                    (_, Some(err)) => {
                                        ui.models_errors.insert(plugin_id, err);
                                    }
                                    (Some(list), None) => {
                                        if list.is_empty() {
                                            ui.models_errors.insert(
                                                plugin_id,
                                                "接口返回了空模型列表".to_string(),
                                            );
                                        } else {
                                            ui.models_errors.remove(&plugin_id);
                                            ui.models.insert(plugin_id, list);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let view = st.borrow().view.clone();
                            if let Some(view) = view {
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        MainToApp::Shutdown => cx.quit(),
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
    use overlay_proto::*;

    fn snap_with_history(n: usize) -> MainSnapshot {
        MainSnapshot {
            settings: MainSettings::default(),
            configured_keys: vec![],
            history: (0..n)
                .map(|i| HistoryEntry {
                    id: i.to_string(),
                    timestamp: i as i64,
                    data: format!("entry-{i}"),
                })
                .collect(),
            processing: false,
            result_text: String::new(),
            result_rev: 0,
            result_error: None,
            result_language: "auto".to_string(),
            result_confidence: 0.0,
            translation: String::new(),
            translation_feedback: None,
            files: vec![],
            update_phase: "idle".to_string(),
            update_version: None,
            update_percent: -1,
            update_message: None,
            last_shot_path: None,
            long_result: None,
            ocr_plugins: vec![],
            translation_plugins: vec![],
            shortcut_issues: vec![],
            banner: None,
            permission_prompt: None,
        }
    }

    fn ui_with(snap: MainSnapshot) -> UiState {
        UiState {
            snapshot: Some(snap),
            tab: Tab::Screenshot,
            prev_tab: Tab::Screenshot,
            settings_page: SettingsPage::General,
            history_open: false,
            history_page: 0,
            menu_open: false,
            editor_text: String::new(),
            seen_result_rev: 0,
            edit: None,
            dragging_split: false,
            window_drag: None,
            banner_seen: None,
            banner_dismissed: false,
            components: None,
            components_error: None,
            component_busy: None,
            component_progress: None,
            component_msgs: HashMap::new(),
            models: HashMap::new(),
            models_errors: HashMap::new(),
            models_loading: None,
            manual_model: HashMap::new(),
            shortcut_recording: None,
            shortcut_capture_error: None,
            focused_file: None,
            pending_file_click: None,
            writer: Mutex::new(BufWriter::new(std::io::stdout())),
            view: None,
            win_w: WIN_W,
            win_h: WIN_H,
            settings_scroll: 0.0,
            settings_max_scroll: 0.0,
            split_area: None,
            logo: None,
            native_window: None,
            long_preview: None,
            long_preview_path: String::new(),
            long_actual: false,
            long_scroll: (0.0, 0.0),
            dpi: 1.0,
            long_view_box: Cell::new((0.0, 0.0, 0.0, 0.0)),
            long_view_content: Cell::new((0.0, 0.0, 0.0, 0.0)),
        }
    }

    #[test]
    fn old_layout_header_has_icon_tabs_and_menu() {
        let ui = ui_with(snap_with_history(0));
        let widgets = build_widgets(&ui);
        let icons: Vec<_> = widgets
            .iter()
            .filter_map(|w| match &w.kind {
                WKind::IconButton { icon, .. } => Some(*icon),
                _ => None,
            })
            .collect();
        assert!(icons.contains(&"camera"));
        assert!(icons.contains(&"folder"));
        assert!(icons.contains(&"image"));
        assert!(icons.contains(&"translate"));
        assert!(widgets
            .iter()
            .any(|w| w.label == "☰" && matches!(w.kind, WKind::Button { .. })));
    }

    #[test]
    fn history_modal_widgets_are_clickable() {
        let mut snap = snap_with_history(10);
        snap.settings = MainSettings::default();
        let mut ui = ui_with(snap);
        ui.history_open = true;
        let widgets = build_widgets(&ui);
        let restore_idx = widgets
            .iter()
            .position(|w| matches!(&w.kind, WKind::Button { act: Act::RestoreHistory(id), .. } if id == "0"))
            .expect("restore button for first entry");
        let restore = &widgets[restore_idx];
        let hit = hit_test(&widgets, (restore.x + 4.0, restore.y + 4.0)).unwrap();
        assert!(matches!(
            widgets[hit].kind,
            WKind::Button { act: Act::RestoreHistory(_), .. }
        ));
    }

    #[test]
    fn permission_prompt_modal_explains_and_guides_to_settings() {
        let mut snap = snap_with_history(0);
        snap.permission_prompt = Some("screen_capture".to_string());
        let ui = ui_with(snap);
        let widgets = build_widgets(&ui);
        assert!(widgets
            .iter()
            .any(|w| w.label.contains("屏幕录制") && w.label.contains("权限")));
        assert!(widgets.iter().any(|w| w.label == "打开系统设置"));
        assert!(widgets.iter().any(|w| matches!(
            &w.kind,
            WKind::Button { act: Act::OpenPermissionSettings(kind), .. } if kind == "screen_capture"
        )));
        assert!(widgets.iter().any(|w| matches!(
            &w.kind,
            WKind::Button { act: Act::DismissPermission, .. }
        )));
        // 关闭权限提示后不再渲染弹窗
        let mut snap2 = snap_with_history(0);
        snap2.permission_prompt = None;
        let widgets2 = build_widgets(&ui_with(snap2));
        assert!(!widgets2.iter().any(|w| w.label == "打开系统设置"));
    }

    #[test]
    fn settings_pages_render_old_sidebar_and_cards() {
        for page in [
            SettingsPage::General,
            SettingsPage::Config,
            SettingsPage::Screenshot,
            SettingsPage::Api,
            SettingsPage::Shortcuts,
            SettingsPage::Update,
            SettingsPage::About,
        ] {
            let mut ui = ui_with(snap_with_history(0));
            ui.tab = Tab::Settings;
            ui.settings_page = page;
            let widgets = build_widgets(&ui);
            assert!(widgets.len() > 6);
            assert!(widgets.iter().any(|w| w.label == "← 返回"));
            assert!(widgets.iter().any(|w| w.label == "常规"));
        }
    }

    #[test]
    fn screenshot_tab_has_primary_button_and_empty_logo_state() {
        let ui = ui_with(snap_with_history(0));
        let widgets = build_widgets(&ui);
        assert!(widgets
            .iter()
            .any(|w| w.label == "截图" && matches!(w.kind, WKind::Button { style: BtnStyle::Primary, .. })));
        assert!(widgets.iter().any(|w| matches!(w.kind, WKind::Logo { .. })));
    }

    #[test]
    fn text_values_use_redacted_api_key_placeholder() {
        let mut snap = snap_with_history(0);
        snap.configured_keys.push("openai-vision".to_string());
        assert_eq!(plugin_field_value(&snap, "openai-vision", "apiKey"), "");
        assert_eq!(plugin_field_value(&snap, "openai-vision", "baseUrl"), "");
    }
    #[test]
    fn file_rows_are_previewable_widgets_with_focus_state() {
        let mut snap = snap_with_history(0);
        snap.files = vec!["/tmp/a.png".to_string(), "/tmp/b.png".to_string()];
        let mut ui = ui_with(snap);
        ui.tab = Tab::File;
        let widgets = build_widgets(&ui);
        let row = widgets
            .iter()
            .find(|w| matches!(w.kind, WKind::FileItem { index: 0 }))
            .expect("first file row");
        assert_eq!(row.label, "a.png");
        assert!(!row.active);
        ui.focused_file = Some(0);
        let widgets = build_widgets(&ui);
        let row = widgets
            .iter()
            .find(|w| matches!(w.kind, WKind::FileItem { index: 0 }))
            .expect("focused file row");
        assert!(row.active);
    }

    #[test]
    fn api_settings_show_local_component_panels_for_local_engines() {
        let mut snap = snap_with_history(0);
        snap.settings.active_ocr_plugin = "rapid-ocr".to_string();
        snap.settings.active_translation_plugin = "hymt-translate".to_string();
        let mut ui = ui_with(snap);
        ui.tab = Tab::Settings;
        ui.settings_page = SettingsPage::Api;
        ui.components = Some(ComponentsStatus {
            runtime_installed: false,
            runtime_bundled: true,
            runtime_download_mb: 67,
            ocr: ComponentStatusInfo {
                installed: false,
                version: String::new(),
                quant: String::new(),
                disk_bytes: 0,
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
            runtime_bytes: 0,
        });
        let widgets = build_widgets(&ui);
        assert!(widgets
            .iter()
            .any(|w| w.label.contains("本地识别引擎：未安装")));
        assert!(widgets
            .iter()
            .any(|w| w.label.contains("本地翻译模型：未安装")));
        assert!(widgets
            .iter()
            .any(|w| matches!(w.kind, WKind::Button { act: Act::InstallComponent("ocr"), .. })));
        assert!(widgets
            .iter()
            .any(|w| matches!(w.kind, WKind::Button { act: Act::InstallComponent("translate"), .. })));
        // 选中 Indra 时展示 Indra 面板
        let mut snap2 = ui.snapshot.clone().unwrap();
        snap2.settings.active_ocr_plugin = "indra-ocr".to_string();
        ui.snapshot = Some(snap2);
        let widgets = build_widgets(&ui);
        assert!(widgets
            .iter()
            .any(|w| w.label.contains("Indra 识别引擎：未安装")));
        assert!(widgets
            .iter()
            .any(|w| matches!(w.kind, WKind::Button { act: Act::InstallComponent("indra"), .. })));
    }

    #[test]
    fn component_busy_state_shows_progress_and_disables_install() {
        let mut snap = snap_with_history(0);
        snap.settings.active_ocr_plugin = "rapid-ocr".to_string();
        let mut ui = ui_with(snap);
        ui.tab = Tab::Settings;
        ui.settings_page = SettingsPage::Api;
        ui.components = Some(ComponentsStatus {
            runtime_installed: false,
            runtime_bundled: true,
            runtime_download_mb: 67,
            ocr: ComponentStatusInfo {
                installed: false,
                version: String::new(),
                quant: String::new(),
                disk_bytes: 0,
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
            runtime_bytes: 0,
        });
        ui.component_busy = Some("ocr".to_string());
        ui.component_progress = Some(("packages".to_string(), 42, "正在安装依赖…".to_string()));
        ui.component_msgs.insert("indra".to_string(), "安装失败：网络错误".to_string());
        let widgets = build_widgets(&ui);
        assert!(widgets.iter().any(|w| w.label == "下载中…"));
        assert!(widgets.iter().any(|w| w.label == "正在安装依赖…"));
    }

    #[test]
    fn model_field_fetches_and_switches_between_dropdown_and_manual() {
        let mut snap = snap_with_history(0);
        snap.settings.active_ocr_plugin = "openai-vision".to_string();
        let mut ui = ui_with(snap);
        ui.tab = Tab::Settings;
        ui.settings_page = SettingsPage::Api;
        let widgets = build_widgets(&ui);
        assert!(widgets
            .iter()
            .any(|w| matches!(w.kind, WKind::Select { act: Act::CycleModel(ref p) } if p == "openai-vision")));
        assert!(widgets
            .iter()
            .any(|w| w.label == "拉取模型列表"
                && matches!(w.kind, WKind::Button { act: Act::FetchModels(ref p), .. } if p == "openai-vision")));
        assert!(widgets
            .iter()
            .any(|w| w.label == "手动"
                && matches!(w.kind, WKind::Button { act: Act::ToggleManualModel(ref p), .. } if p == "openai-vision")));
        // 默认模型来自插件默认值
        assert!(widgets.iter().any(|w| w.value == "gpt-4o"));

        ui.manual_model.insert("openai-vision".to_string(), true);
        let widgets = build_widgets(&ui);
        assert!(widgets.iter().any(|w| matches!(
            &w.kind,
            WKind::TextField(Field::Plugin { plugin, key }) if plugin == "openai-vision" && *key == "model"
        )));
        assert!(widgets.iter().any(|w| w.label == "下拉"));

        ui.manual_model.insert("openai-vision".to_string(), false);
        ui.models_loading = Some("openai-vision".to_string());
        ui.models
            .insert("openai-vision".to_string(), vec!["gpt-4o".into(), "gpt-4o-mini".into()]);
        let widgets = build_widgets(&ui);
        assert!(widgets.iter().any(|w| w.label == "拉取中..."));
        assert!(widgets.iter().any(|w| w.label == "已拉取 2 个模型"));

        ui.models_loading = None;
        ui.models_errors
            .insert("openai-vision".to_string(), "接口返回了空模型列表".to_string());
        let widgets = build_widgets(&ui);
        assert!(widgets.iter().any(|w| w.label == "接口返回了空模型列表"));
    }

    #[test]
    fn plugin_defaults_fill_missing_fields_without_overwriting() {
        let mut settings = MainSettings::default();
        assert!(ensure_plugin_defaults(&mut settings, "qwen-vision"));
        assert_eq!(setting_str(&settings, "qwen-vision", "model"), "qwen-vl-max");
        assert_eq!(setting_str(&settings, "qwen-vision", "maxTokens"), "1024");
        // 已有值不覆盖
        let entry = settings
            .plugin_settings
            .get_mut("qwen-vision")
            .unwrap()
            .as_object_mut()
            .unwrap();
        entry.insert("model".into(), serde_json::Value::String("custom".into()));
        assert!(!ensure_plugin_defaults(&mut settings, "qwen-vision"));
        assert_eq!(setting_str(&settings, "qwen-vision", "model"), "custom");
        assert_eq!(current_model(&settings, "qwen-vision"), "custom");
        // 无默认值的插件不写入
        assert!(!ensure_plugin_defaults(&mut settings, "rapid-ocr"));
        assert!(!settings.plugin_settings.contains_key("rapid-ocr"));
    }

    #[test]
    fn shortcut_capture_maps_modifiers_and_rejects_invalid_keys() {
        use gpui::Modifiers;
        let ks = gpui::Keystroke {
            modifiers: Modifiers {
                platform: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                shift: true,
                ..Default::default()
            },
            key: "s".into(),
            key_char: None,
        };
        assert_eq!(shortcut_from_keystroke(&ks).unwrap(), "CmdOrCtrl+Shift+S");
        let bare = gpui::Keystroke {
            modifiers: Modifiers::default(),
            key: "a".into(),
            key_char: None,
        };
        assert!(shortcut_from_keystroke(&bare).unwrap_err().contains("必须配合"));
        let esc = gpui::Keystroke {
            modifiers: Modifiers {
                platform: cfg!(target_os = "macos"),
                ..Default::default()
            },
            key: "escape".into(),
            key_char: None,
        };
        assert!(shortcut_from_keystroke(&esc).unwrap_err().contains("Esc"));
        assert!(is_modifier_only_key("shift"));
        assert!(validate_shortcut("CmdOrCtrl+Shift+S").is_none());
        assert_eq!(
            validate_shortcut("CmdOrCtrl+NotAKey").unwrap(),
            "这个按键不支持，请换一个组合"
        );
        assert!(validate_shortcut("Ctrl+Shift+S").is_none());
        assert_eq!(
            validate_shortcut("S").unwrap(),
            "必须配合 Ctrl / Alt / Shift 使用，否则这个键会被本应用独占"
        );
        assert_eq!(format_shortcut(""), "未启用");
        assert!(format_shortcut("CmdOrCtrl+Shift+S").contains('S'));
    }

    #[test]
    fn shortcuts_page_renders_record_controls_and_warnings() {
        let mut snap = snap_with_history(0);
        snap.settings.shortcuts.screenshot = "Alt+A".into();
        snap.shortcut_issues.push(Feedback {
            ok: false,
            message: "复制文本热键已被其他软件占用".into(),
        });
        let mut ui = ui_with(snap);
        ui.tab = Tab::Settings;
        ui.settings_page = SettingsPage::Shortcuts;
        let widgets = build_widgets(&ui);
        assert!(widgets.iter().any(|w| matches!(
            w.kind,
            WKind::Button { act: Act::RecordShortcut("screenshot"), .. }
        )));
        assert!(widgets.iter().any(|w| w.label == "恢复默认"));
        assert!(widgets.iter().any(|w| w.label == "禁用"));
        assert!(widgets
            .iter()
            .any(|w| w.label.contains("复制文本热键已被其他软件占用")));
        let expected = format_shortcut("Alt+A");
        assert!(widgets.iter().any(|w| w.label == expected));

        ui.shortcut_recording = Some("copy".into());
        let widgets = build_widgets(&ui);
        assert!(widgets.iter().any(|w| w.label == "请按下快捷键…"));
        assert!(widgets.iter().any(|w| w.label.contains("需要配合 Ctrl / Alt / Shift")));
        ui.shortcut_capture_error = Some("必须配合 Ctrl / Alt / Shift 使用".into());
        let widgets = build_widgets(&ui);
        assert!(widgets.iter().any(|w| w.label.contains("必须配合 Ctrl / Alt / Shift 使用")));
    }

}
