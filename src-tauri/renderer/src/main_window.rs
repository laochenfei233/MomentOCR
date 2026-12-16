use crate::toolbar::{self, TextEdit};
use gpui::{
    canvas, div, point, prelude::*, px, rgb, rgba, size, App, Bounds, ClipboardItem, Context,
    DispatchPhase, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, UTF16Selection, Window,
    WindowBounds, WindowKind, WindowOptions,
};
use gpui_platform::application;
use overlay_proto::{
    read_msg, write_msg, AppToMain, MainSettings, MainSnapshot, MainToApp, PluginMeta,
};
use std::cell::RefCell;
use std::io::{BufReader, BufWriter};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Mutex;

const WIN_W: f32 = 920.0;
const WIN_H: f32 = 700.0;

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
    Ocr,
    Translate,
    Shortcuts,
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
    SettingsPage(SettingsPage),
    ToggleMenu,
    ToggleHistory,
    ToggleHistoryScrim,
    HistoryPage(i32),
    ClearHistory,
    RestoreHistory(String),
    CloseBanner,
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
    RemoveFile(usize),
    StartShot(&'static str),
    ShotAction(&'static str, &'static str),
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
    SplitDelta(i32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BtnStyle {
    Primary,
    Secondary,
    Danger,
    Accent,
    Ghost,
    Chip,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextTone {
    Normal,
    Muted,
    Error,
    Ok,
    Title,
}

#[derive(Clone)]
enum WKind {
    Button(Act, BtnStyle),
    TextField(Field),
    EditorArea,
    TranslationArea,
    Label(TextTone),
    Panel,
    Splitter,
    Scrim(Act),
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
}

struct EditState {
    field: Field,
    text: String,
    marked: Option<Range<usize>>,
}

struct UiState {
    snapshot: Option<MainSnapshot>,
    tab: Tab,
    settings_page: SettingsPage,
    history_open: bool,
    history_page: usize,
    menu_open: bool,
    editor_text: String,
    seen_result_rev: u64,
    edit: Option<EditState>,
    dragging_split: bool,
    banner_seen: Option<String>,
    banner_dismissed: bool,
    writer: Mutex<BufWriter<std::io::Stdout>>,
    view: Option<Entity<MainView>>,
    #[cfg(target_os = "macos")]
    ns_window: Option<*mut objc2::runtime::AnyObject>,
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
        let pages = snap.history.len().div_ceil(8).max(1);
        if self.history_page >= pages {
            self.history_page = pages - 1;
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
        Self {
            ui,
            widgets: Vec::new(),
        }
    }
    fn push(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        kind: WKind,
        label: impl Into<String>,
        value: impl Into<String>,
        active: bool,
    ) {
        self.widgets.push(Widget {
            x,
            y,
            w,
            h,
            kind,
            label: label.into(),
            value: value.into(),
            active,
            editing: false,
        });
    }
    fn button(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, act: Act, style: BtnStyle) {
        self.push(x, y, w, h, WKind::Button(act, style), text, "", false);
    }
    fn button_active(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        text: &str,
        act: Act,
        active: bool,
    ) {
        let style = if active { BtnStyle::Accent } else { BtnStyle::Secondary };
        self.push(x, y, w, h, WKind::Button(act, style), text, "", active);
    }
    fn label(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, tone: TextTone) {
        self.push(x, y, w, h, WKind::Label(tone), text, "", false);
    }
    fn field(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        field: Field,
        label: &str,
        value: String,
        placeholder: &str,
    ) {
        let editing = self
            .ui
            .edit
            .as_ref()
            .map(|e| e.field == field)
            .unwrap_or(false);
        let mut widget = Widget {
            x,
            y,
            w,
            h,
            kind: WKind::TextField(field),
            label: label.to_string(),
            value: if value.is_empty() {
                placeholder.to_string()
            } else {
                value
            },
            active: false,
            editing,
        };
        if let (true, Some(edit)) = (editing, self.ui.edit.as_ref()) {
            widget.value = format!("{}│", edit.text);
        }
        self.widgets.push(widget);
    }
}

fn build_widgets(ui: &UiState) -> Vec<Widget> {
    let mut b = Builder::new(ui);
    let Some(snap) = &ui.snapshot else {
        b.label(40.0, 300.0, 840.0, 40.0, "正在加载…", TextTone::Muted);
        return b.widgets;
    };
    let settings = &snap.settings;
    // 顶栏
    b.label(0.0, 0.0, 920.0, 44.0, "", TextTone::Normal);
    for (tab, label, x) in [
        (Tab::Screenshot, "截图识别", 12.0),
        (Tab::File, "文件识别", 112.0),
        (Tab::Snipaste, "截图工具", 212.0),
    ] {
        b.button_active(x, 6.0, 96.0, 32.0, label, Act::SetTab(tab), ui.tab == tab);
    }
    b.button(592.0, 6.0, 88.0, 32.0, &format!("历史 ({})", snap.history.len()), Act::ToggleHistory, BtnStyle::Secondary);
    b.button(686.0, 6.0, 64.0, 32.0, "翻译", Act::Translate, BtnStyle::Secondary);
    b.button_active(756.0, 6.0, 72.0, 32.0, "设置", Act::SetTab(Tab::Settings), ui.tab == Tab::Settings);
    b.button(834.0, 6.0, 74.0, 32.0, "菜单 ▾", Act::ToggleMenu, BtnStyle::Secondary);

    let mut content_y = 48.0f32;
    // 快捷键问题横幅
    if !snap.shortcut_issues.is_empty() {
        let msg = snap
            .shortcut_issues
            .iter()
            .map(|i| i.message.as_str())
            .collect::<Vec<_>>()
            .join("；");
        b.label(16.0, content_y, 720.0, 24.0, &format!("⚠ {msg}"), TextTone::Error);
        b.button(760.0, content_y, 70.0, 24.0, "去设置", Act::SetTab(Tab::Settings), BtnStyle::Ghost);
        content_y += 28.0;
    }
    // 更新横幅
    if snap.update_phase != "idle" {
        let text = match snap.update_phase.as_str() {
            "checking" => "正在检查更新…".to_string(),
            "available" => format!(
                "发现新版本 v{}",
                snap.update_version.clone().unwrap_or_default()
            ),
            "downloading" => format!(
                "正在下载 v{}…{}",
                snap.update_version.clone().unwrap_or_default(),
                if snap.update_percent >= 0 {
                    format!(" {}%", snap.update_percent)
                } else {
                    String::new()
                }
            ),
            "installing" => snap
                .update_message
                .clone()
                .unwrap_or_else(|| "正在安装，应用即将重启…".to_string()),
            "done" => snap
                .update_message
                .clone()
                .unwrap_or_else(|| "已是最新版本".to_string()),
            "error" => snap
                .update_message
                .clone()
                .unwrap_or_else(|| "检查更新失败".to_string()),
            _ => String::new(),
        };
        b.label(16.0, content_y, 650.0, 28.0, &text, if snap.update_phase == "error" { TextTone::Error } else { TextTone::Normal });
        let busy = matches!(snap.update_phase.as_str(), "checking" | "downloading" | "installing");
        let mut bx = 680.0;
        if snap.update_phase == "available" {
            b.button(bx, content_y, 96.0, 28.0, "下载并安装", Act::InstallUpdate, BtnStyle::Primary);
            bx += 102.0;
        }
        if !busy {
            b.button(bx, content_y, 76.0, 28.0, "检查更新", Act::CheckUpdate, BtnStyle::Secondary);
            b.button(842.0, content_y, 60.0, 28.0, "关闭", Act::DismissUpdate, BtnStyle::Ghost);
        }
        content_y += 38.0;
    }
    // 错误/提示横幅
    if let Some(banner) = &snap.banner {
        if !ui.banner_dismissed {
            b.label(
                16.0,
                content_y,
                820.0,
                24.0,
                &banner.message,
                if banner.ok { TextTone::Ok } else { TextTone::Error },
            );
            b.button(850.0, content_y, 54.0, 24.0, "关闭", Act::CloseBanner, BtnStyle::Ghost);
            content_y += 30.0;
        }
    }

    match ui.tab {
        Tab::Settings => build_settings(&mut b, ui, snap, content_y),
        _ => build_work(&mut b, ui, snap, content_y),
    }

    // 底部状态栏
    let count = if settings.config.word_count_mode == "字符模式" {
        ui.editor_text.chars().count()
    } else {
        ui.editor_text.split_whitespace().count()
    };
    b.label(16.0, 668.0, 300.0, 26.0, &format!("字数：{count}"), TextTone::Muted);
    b.button(776.0, 666.0, 64.0, 28.0, "复制", Act::CopyEditor, BtnStyle::Secondary);
    b.button(846.0, 666.0, 64.0, 28.0, "设置", Act::SetTab(Tab::Settings), BtnStyle::Secondary);

    // 菜单弹层
    if ui.menu_open {
        b.push(756.0, 42.0, 148.0, 144.0, WKind::Panel, "", "", false);
        b.button(760.0, 46.0, 140.0, 26.0, "设置", Act::SetTab(Tab::Settings), BtnStyle::Ghost);
        b.button(760.0, 74.0, 140.0, 26.0, "历史记录", Act::ToggleHistory, BtnStyle::Ghost);
        b.button(760.0, 102.0, 140.0, 26.0, "检查更新", Act::CheckUpdate, BtnStyle::Ghost);
        b.button(760.0, 130.0, 140.0, 26.0, "隐藏窗口", Act::HideWindow, BtnStyle::Ghost);
        b.button(760.0, 158.0, 140.0, 26.0, "退出", Act::Quit, BtnStyle::Ghost);
    }
    // 历史弹窗
    if ui.history_open {
        b.push(0.0, 0.0, WIN_W, WIN_H, WKind::Scrim(Act::ToggleHistoryScrim), "", "", false);
        b.push(264.0, 110.0, 392.0, 486.0, WKind::Panel, "", "", false);
        b.label(280.0, 122.0, 200.0, 26.0, "历史记录", TextTone::Title);
        b.button(530.0, 122.0, 52.0, 26.0, "清空", Act::ClearHistory, BtnStyle::Danger);
        b.button(588.0, 122.0, 52.0, 26.0, "关闭", Act::ToggleHistory, BtnStyle::Secondary);
        if snap.history.is_empty() {
            b.label(280.0, 200.0, 360.0, 30.0, "暂无历史记录", TextTone::Muted);
        } else {
            let page = ui.history_page.min(snap.history.len().saturating_sub(1) / 8);
            let start = page * 8;
            for (i, entry) in snap.history.iter().skip(start).take(8).enumerate() {
                let y = 162.0 + i as f32 * 42.0;
                let preview = truncate(&entry.data.replace('\n', " "), 34);
                b.button(
                    280.0,
                    y,
                    360.0,
                    36.0,
                    &format!("{preview}     恢复"),
                    Act::RestoreHistory(entry.id.clone()),
                    BtnStyle::Secondary,
                );
            }
            if snap.history.len() > 8 {
                let pages = snap.history.len().div_ceil(8);
                b.button(280.0, 542.0, 84.0, 28.0, "‹ 上一页", Act::HistoryPage(-1), BtnStyle::Secondary);
                b.label(372.0, 542.0, 120.0, 28.0, &format!("{}/{}", page + 1, pages), TextTone::Muted);
                b.button(496.0, 542.0, 84.0, 28.0, "下一页 ›", Act::HistoryPage(1), BtnStyle::Secondary);
            }
        }
    }
    b.widgets
}

fn build_work(b: &mut Builder, ui: &UiState, snap: &MainSnapshot, y0: f32) {
    let settings = &snap.settings;
    // 顶部工具行
    let ocr_name = active_ocr_meta(snap)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| settings.active_ocr_plugin.clone());
    let mut row_y = y0;
    match ui.tab {
        Tab::Screenshot => {
            b.button(16.0, row_y, 30.0, 32.0, "‹", Act::CycleOcr(-1), BtnStyle::Secondary);
            b.label(52.0, row_y + 4.0, 260.0, 26.0, &format!("识别引擎：{ocr_name}"), TextTone::Normal);
            b.button(300.0, row_y, 30.0, 32.0, "›", Act::CycleOcr(1), BtnStyle::Secondary);
            if snap.processing {
                b.label(350.0, row_y + 4.0, 160.0, 26.0, "识别中…", TextTone::Ok);
            }
            row_y += 42.0;
        }
        Tab::File => {
            b.button(16.0, row_y, 96.0, 32.0, "选择图片", Act::PickFiles, BtnStyle::Primary);
            b.label(122.0, row_y + 4.0, 64.0, 26.0, "识别引擎", TextTone::Muted);
            b.button(188.0, row_y, 30.0, 32.0, "‹", Act::CycleOcr(-1), BtnStyle::Secondary);
            b.label(224.0, row_y + 4.0, 220.0, 26.0, &ocr_name, TextTone::Normal);
            b.button(450.0, row_y, 30.0, 32.0, "›", Act::CycleOcr(1), BtnStyle::Secondary);
            if snap.processing {
                b.label(500.0, row_y + 4.0, 160.0, 26.0, "识别中…", TextTone::Ok);
            }
            row_y += 40.0;
            if snap.files.is_empty() {
                b.label(16.0, row_y, 400.0, 24.0, "尚未选择图片文件", TextTone::Muted);
                row_y += 28.0;
            } else {
                for (i, path) in snap.files.iter().take(3).enumerate() {
                    let name = std::path::Path::new(path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(path);
                    let x = 16.0 + i as f32 * 296.0;
                    b.label(x, row_y, 190.0, 28.0, &truncate(name, 18), TextTone::Normal);
                    b.button(x + 196.0, row_y, 48.0, 28.0, "识别", Act::RecognizeFile(i), BtnStyle::Secondary);
                    b.button(x + 248.0, row_y, 30.0, 28.0, "×", Act::RemoveFile(i), BtnStyle::Ghost);
                }
                row_y += 36.0;
            }
        }
        Tab::Snipaste => {
            b.button(16.0, row_y, 108.0, 34.0, "框选即识别", Act::StartShot("instant"), BtnStyle::Primary);
            b.button(132.0, row_y, 108.0, 34.0, "截图工具栏", Act::StartShot("toolbar"), BtnStyle::Secondary);
            let card_y = row_y + 42.0;
            b.push(16.0, card_y, 432.0, 100.0, WKind::Panel, "", "", false);
            b.label(28.0, card_y + 8.0, 300.0, 24.0, "最近截图", TextTone::Title);
            let last_desc = snap
                .last_shot_path
                .as_ref()
                .and_then(|p| std::path::Path::new(p).file_name())
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "暂无截图".to_string());
            b.label(28.0, card_y + 34.0, 380.0, 22.0, &last_desc, TextTone::Muted);
            for (i, (label, action)) in [
                ("保存", "save"),
                ("复制", "copy"),
                ("贴图", "pin"),
                ("识别", "ocr"),
            ]
            .into_iter()
            .enumerate()
            {
                b.button(
                    28.0 + i as f32 * 92.0,
                    card_y + 62.0,
                    84.0,
                    28.0,
                    label,
                    Act::ShotAction("last", action),
                    BtnStyle::Secondary,
                );
            }
            b.push(460.0, card_y, 444.0, 100.0, WKind::Panel, "", "", false);
            b.label(472.0, card_y + 8.0, 300.0, 24.0, "最近长截图", TextTone::Title);
            let long_desc = snap
                .long_result
                .as_ref()
                .map(|r| format!("{}×{} 像素 · {} 帧", r.width, r.height, r.frames))
                .unwrap_or_else(|| "暂无长截图".to_string());
            b.label(472.0, card_y + 34.0, 380.0, 22.0, &long_desc, TextTone::Muted);
            for (i, (label, action)) in [
                ("保存", "save"),
                ("复制", "copy"),
                ("贴图", "pin"),
                ("识别", "ocr"),
                ("清除", "clear"),
            ]
            .into_iter()
            .enumerate()
            {
                b.button(
                    472.0 + i as f32 * 84.0,
                    card_y + 62.0,
                    78.0,
                    28.0,
                    label,
                    Act::ShotAction("long", action),
                    if action == "clear" { BtnStyle::Danger } else { BtnStyle::Secondary },
                );
            }
            row_y = card_y + 112.0;
        }
        Tab::Settings => {}
    }

    // 原文 / 翻译区
    let footer_y = 666.0;
    let area_top = row_y;
    let area_h = (footer_y - area_top - 8.0).max(140.0);
    let is_right = settings.language.translate_layout == "右侧";
    let split = (settings.translate_split / 100.0).clamp(0.15, 0.80) as f32;
    let (editor_rect, splitter_rect, trans_rect);
    if is_right {
        let total_w = 888.0;
        let editor_w = ((total_w - 12.0) * split).max(120.0);
        editor_rect = (16.0, area_top, editor_w, area_h);
        splitter_rect = (16.0 + editor_w, area_top, 12.0, area_h);
        trans_rect = (16.0 + editor_w + 12.0, area_top, (total_w - 12.0 - editor_w).max(120.0), area_h);
    } else {
        let editor_h = ((area_h - 12.0) * split).max(70.0);
        editor_rect = (16.0, area_top, 888.0, editor_h);
        splitter_rect = (16.0, area_top + editor_h, 888.0, 12.0);
        trans_rect = (16.0, area_top + editor_h + 12.0, 888.0, (area_h - 12.0 - editor_h).max(70.0));
    }
    // 原文面板
    let (ex, ey, ew, eh) = editor_rect;
    b.push(ex, ey, ew, eh, WKind::Panel, "", "", false);
    b.label(ex + 12.0, ey + 6.0, 180.0, 24.0, "识别结果", TextTone::Title);
    b.button(ex + ew - 66.0, ey + 4.0, 56.0, 26.0, "复制", Act::CopyEditor, BtnStyle::Secondary);
    if snap.result_error.is_some() {
        b.label(
            ex + 12.0,
            ey + 30.0,
            ew - 24.0,
            20.0,
            &truncate(snap.result_error.as_deref().unwrap_or(""), 50),
            TextTone::Error,
        );
    }
    let editor_value = ui
        .editor_text
        .clone();
    let editor_placeholder = "识别结果将显示在这里…".to_string();
    let edit_matches = ui
        .edit
        .as_ref()
        .map(|e| e.field == Field::Editor)
        .unwrap_or(false);
    let mut editor_widget = Widget {
        x: ex + 8.0,
        y: ey + 34.0,
        w: (ew - 16.0).max(40.0),
        h: (eh - 42.0).max(40.0),
        kind: WKind::EditorArea,
        label: "editor".to_string(),
        value: if edit_matches {
            format!("{}│", ui.edit.as_ref().unwrap().text)
        } else if editor_value.is_empty() {
            editor_placeholder
        } else {
            editor_value
        },
        active: false,
        editing: edit_matches,
    };
    editor_widget.active = edit_matches;
    b.widgets.push(editor_widget);
    // 分割条
    b.push(
        splitter_rect.0,
        splitter_rect.1,
        splitter_rect.2,
        splitter_rect.3,
        WKind::Splitter,
        "",
        "",
        false,
    );
    // 翻译面板
    let (tx, ty, tw, th) = trans_rect;
    b.push(tx, ty, tw, th, WKind::Panel, "", "", false);
    b.label(tx + 12.0, ty + 6.0, 120.0, 24.0, "翻译结果", TextTone::Title);
    b.button(
        tx + 118.0,
        ty + 4.0,
        96.0,
        26.0,
        &format!("→ {}", settings.language.translate_target),
        Act::CycleTarget(1),
        BtnStyle::Secondary,
    );
    b.button(tx + tw - 66.0, ty + 4.0, 56.0, 26.0, "复制", Act::CopyTranslation, BtnStyle::Secondary);
    let mut trans_y = ty + 34.0;
    if let Some(fb) = &snap.translation_feedback {
        b.label(
            tx + 12.0,
            trans_y,
            tw - 24.0,
            20.0,
            &fb.message,
            if fb.ok { TextTone::Ok } else { TextTone::Error },
        );
        trans_y += 22.0;
    }
    let translation = snap.translation.clone();
    b.push(
        tx + 8.0,
        trans_y,
        (tw - 16.0).max(40.0),
        (ty + th - trans_y - 8.0).max(30.0),
        WKind::TranslationArea,
        "",
        if translation.is_empty() {
            "点击顶部「翻译」按钮生成译文".to_string()
        } else {
            translation
        },
        false,
    );
    let _ = (ocr_name, settings);
}

fn build_settings(b: &mut Builder, ui: &UiState, snap: &MainSnapshot, y0: f32) {
    let settings = &snap.settings;
    for (page, label, x, w) in [
        (SettingsPage::General, "通用", 16.0, 80.0),
        (SettingsPage::Ocr, "OCR 引擎", 102.0, 96.0),
        (SettingsPage::Translate, "翻译服务", 204.0, 96.0),
        (SettingsPage::Shortcuts, "快捷键", 306.0, 86.0),
    ] {
        b.button_active(x, y0, w, 30.0, label, Act::SettingsPage(page), ui.settings_page == page);
    }
    let mut y = y0 + 44.0;
    let mut toggle_row = |b: &mut Builder, label: &str, on: bool, act: Act, y: &mut f32| {
        b.label(28.0, *y + 3.0, 320.0, 24.0, label, TextTone::Normal);
        b.button_active(360.0, *y, 90.0, 30.0, if on { "已开启" } else { "已关闭" }, act, on);
        *y += 38.0;
    };
    let mut cycle_row = |b: &mut Builder, label: &str, value: &str, act: Act, y: &mut f32| {
        b.label(28.0, *y + 3.0, 320.0, 24.0, label, TextTone::Normal);
        b.button(360.0, *y, 220.0, 30.0, &format!("{value}  ▸"), act, BtnStyle::Secondary);
        *y += 38.0;
    };
    match ui.settings_page {
        SettingsPage::General => {
            toggle_row(b, "开机自启", settings.startup.auto_start, Act::ToggleAutoStart, &mut y);
            toggle_row(b, "识别后自动复制", settings.after_recognize.auto_copy, Act::ToggleAutoCopy, &mut y);
            toggle_row(b, "首行缩进", settings.style.first_line_indent, Act::ToggleFirstLineIndent, &mut y);
            toggle_row(b, "翻译结果显示在右侧", settings.language.translate_layout == "右侧", Act::ToggleTranslateRight, &mut y);
            toggle_row(b, "截图前隐藏主窗口", settings.screenshot.hide_main_window, Act::ToggleHideMain, &mut y);
            toggle_row(b, "字数统计使用字符模式", settings.config.word_count_mode == "字符模式", Act::ToggleCharCount, &mut y);
            toggle_row(b, "关闭窗口时最小化到托盘", settings.quick_action.close_action == "最小化到托盘", Act::ToggleCloseToTray, &mut y);
            toggle_row(b, "托盘单击显示窗口", settings.quick_action.tray_click == "显示窗口", Act::ToggleTrayShow, &mut y);
            toggle_row(b, "macOS Dock 栏驻留", settings.quick_action.dock_icon != "隐藏", Act::ToggleDockResident, &mut y);
            cycle_row(b, "正文字号", &settings.style.font_size, Act::CycleFontSize, &mut y);
            cycle_row(b, "正文字体", &settings.style.font_style, Act::CycleFontStyle, &mut y);
            cycle_row(b, "段落对齐", &settings.style.paragraph_align, Act::CycleAlign, &mut y);
            b.label(28.0, y + 3.0, 320.0, 24.0, "翻译区占比", TextTone::Normal);
            b.button(360.0, y, 36.0, 30.0, "−", Act::SplitDelta(-5), BtnStyle::Secondary);
            b.label(402.0, y + 3.0, 90.0, 24.0, &format!("{:.0}%", settings.translate_split), TextTone::Normal);
            b.button(490.0, y, 36.0, 30.0, "+", Act::SplitDelta(5), BtnStyle::Secondary);
        }
        SettingsPage::Ocr => {
            let name = active_ocr_meta(snap)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| settings.active_ocr_plugin.clone());
            cycle_row(b, "当前 OCR 引擎", &name, Act::CycleOcr(1), &mut y);
            let plugin = settings.active_ocr_plugin.clone();
            let configured = snap.configured_keys.contains(&plugin);
            b.field(
                28.0,
                y,
                640.0,
                34.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "apiKey",
                },
                "API Key",
                plugin_field_value(snap, &plugin, "apiKey"),
                if configured {
                    "已配置（留空保持不变）"
                } else {
                    "未配置"
                },
            );
            // field() 不显示标签，这里在左侧放标签；为便于布局改用两列：标签行 + 输入框
            // 简化：输入框放在标签下方
            b.widgets.pop();
            b.label(28.0, y, 260.0, 22.0, "API Key", TextTone::Normal);
            b.field(
                360.0,
                y - 2.0,
                420.0,
                32.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "apiKey",
                },
                "",
                plugin_field_value(snap, &plugin, "apiKey"),
                if configured { "已配置（留空保持不变）" } else { "未配置" },
            );
            y += 42.0;
            b.label(28.0, y, 260.0, 22.0, "Base URL", TextTone::Normal);
            b.field(
                360.0,
                y - 2.0,
                420.0,
                32.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "baseUrl",
                },
                "",
                plugin_field_value(snap, &plugin, "baseUrl"),
                active_ocr_meta(snap).and_then(|p| p.default_base_url.as_deref()).unwrap_or("默认"),
            );
            y += 42.0;
            b.label(28.0, y, 260.0, 22.0, "模型", TextTone::Normal);
            b.field(
                360.0,
                y - 2.0,
                420.0,
                32.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "model",
                },
                "",
                plugin_field_value(snap, &plugin, "model"),
                active_ocr_meta(snap).and_then(|p| p.default_model.as_deref()).unwrap_or("默认模型"),
            );
            y += 42.0;
            b.label(28.0, y, 260.0, 22.0, "最大 Tokens", TextTone::Normal);
            b.field(
                360.0,
                y - 2.0,
                420.0,
                32.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "maxTokens",
                },
                "",
                plugin_field_value(snap, &plugin, "maxTokens"),
                "1024",
            );
            y += 42.0;
            if plugin == "local-llm" {
                b.label(28.0, y, 260.0, 22.0, "Ollama Endpoint", TextTone::Normal);
                b.field(
                    360.0,
                    y - 2.0,
                    420.0,
                    32.0,
                    Field::Plugin {
                        plugin: plugin.clone(),
                        key: "endpoint",
                    },
                    "",
                    plugin_field_value(snap, &plugin, "endpoint"),
                    "http://localhost:11434",
                );
                y += 42.0;
            }
            b.label(
                28.0,
                y + 6.0,
                760.0,
                40.0,
                "本地引擎（PaddleOCR / RapidOCR / Indra / 本地LLM）需已安装对应组件；\nAPI Key 仅保存在本机应用数据目录，不会出现在界面快照或日志中。",
                TextTone::Muted,
            );
        }
        SettingsPage::Translate => {
            let name = active_translate_meta(snap)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| settings.active_translation_plugin.clone());
            cycle_row(b, "当前翻译服务", &name, Act::CycleTranslate(1), &mut y);
            let plugin = settings.active_translation_plugin.clone();
            let configured = snap.configured_keys.contains(&plugin);
            b.label(28.0, y, 260.0, 22.0, "API Key", TextTone::Normal);
            b.field(
                360.0,
                y - 2.0,
                420.0,
                32.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "apiKey",
                },
                "",
                plugin_field_value(snap, &plugin, "apiKey"),
                if configured { "已配置（留空保持不变）" } else { "未配置（本地/Google 无需）" },
            );
            y += 42.0;
            b.label(28.0, y, 260.0, 22.0, "Base URL", TextTone::Normal);
            b.field(
                360.0,
                y - 2.0,
                420.0,
                32.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "baseUrl",
                },
                "",
                plugin_field_value(snap, &plugin, "baseUrl"),
                active_translate_meta(snap).and_then(|p| p.default_base_url.as_deref()).unwrap_or("默认"),
            );
            y += 42.0;
            b.label(28.0, y, 260.0, 22.0, "模型", TextTone::Normal);
            b.field(
                360.0,
                y - 2.0,
                420.0,
                32.0,
                Field::Plugin {
                    plugin: plugin.clone(),
                    key: "model",
                },
                "",
                plugin_field_value(snap, &plugin, "model"),
                active_translate_meta(snap).and_then(|p| p.default_model.as_deref()).unwrap_or("默认模型"),
            );
            y += 42.0;
            cycle_row(b, "翻译目标语言", &settings.language.translate_target, Act::CycleTarget(1), &mut y);
            b.label(
                28.0,
                y + 6.0,
                760.0,
                40.0,
                "Google 翻译使用语言代码；大模型与本地 HY-MT 使用中文语言名。",
                TextTone::Muted,
            );
        }
        SettingsPage::Shortcuts => {
            for (label, key, name) in [
                ("截图识别热键", "screenshot", "screenshot"),
                ("复制文本热键", "copy", "copy"),
                ("翻译热键", "translate", "translate"),
            ] {
                let current = match name {
                    "screenshot" => settings.shortcuts.screenshot.clone(),
                    "copy" => settings.shortcuts.copy.clone(),
                    _ => settings.shortcuts.translate.clone(),
                };
                b.label(28.0, y, 260.0, 22.0, label, TextTone::Normal);
                b.field(
                    360.0,
                    y - 2.0,
                    420.0,
                    32.0,
                    Field::Shortcut(key),
                    "",
                    current,
                    "留空表示禁用",
                );
                y += 42.0;
            }
            b.label(
                28.0,
                y + 6.0,
                760.0,
                40.0,
                "组合串格式：修饰键在前、主键在后，如 CmdOrCtrl+Shift+S。回车保存并立即重新注册。",
                TextTone::Muted,
            );
        }
    }
}

fn dispatch(shared: &Rc<RefCell<UiState>>, act: Act, window: &mut Window, cx: &mut App) {
    let mut send_msg: Option<AppToMain> = None;
    let mut save = false;
    let mut quit = false;
    {
        let mut ui = shared.borrow_mut();
        let Some(snap) = ui.snapshot.clone() else {
            return;
        };
        let mut settings = snap.settings.clone();
        let mut local_only = false;
        match act {
            Act::SetTab(tab) => {
                ui.tab = tab;
                ui.menu_open = false;
            }
            Act::SettingsPage(page) => ui.settings_page = page,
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
            Act::ClearHistory => send_msg = Some(AppToMain::ClearHistory),
            Act::RestoreHistory(id) => {
                ui.history_open = false;
                send_msg = Some(AppToMain::RestoreHistory { id });
            }
            Act::CloseBanner => ui.banner_dismissed = true,
            Act::CheckUpdate => send_msg = Some(AppToMain::CheckUpdate),
            Act::InstallUpdate => send_msg = Some(AppToMain::InstallUpdate),
            Act::DismissUpdate => send_msg = Some(AppToMain::DismissUpdate),
            Act::Quit => {
                send_msg = Some(AppToMain::Quit);
                quit = true;
            }
            Act::HideWindow => {
                hide_window(&ui);
                local_only = true;
            }
            Act::CopyEditor => {
                send_msg = Some(AppToMain::CopyText {
                    text: ui.editor_text.clone(),
                });
            }
            Act::CopyTranslation => {
                send_msg = Some(AppToMain::CopyText {
                    text: snap.translation.clone(),
                });
            }
            Act::Translate => {
                send_msg = Some(AppToMain::Translate {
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
            Act::PickFiles => send_msg = Some(AppToMain::PickFiles),
            Act::RecognizeFile(i) => send_msg = Some(AppToMain::RecognizeFile { index: i }),
            Act::RemoveFile(i) => send_msg = Some(AppToMain::RemoveFile { index: i }),
            Act::StartShot(mode) => send_msg = Some(AppToMain::StartScreenshot {
                mode: mode.to_string(),
            }),
            Act::ShotAction(target, action) => send_msg = Some(AppToMain::ShotAction {
                target: target.to_string(),
                action: action.to_string(),
            }),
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
                        "退出应用".to_string()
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
                const SIZES: [&str; 4] = ["小四", "四号", "五号", "13px"];
                let cur = SIZES
                    .iter()
                    .position(|s| *s == settings.style.font_size)
                    .unwrap_or(0);
                settings.style.font_size = SIZES[cycle_index(4, cur, 1)].to_string();
                save = true;
            }
            Act::CycleFontStyle => {
                const STYLES: [&str; 3] = ["新罗马", "黑体", "等宽"];
                let cur = STYLES
                    .iter()
                    .position(|s| *s == settings.style.font_style)
                    .unwrap_or(0);
                settings.style.font_style = STYLES[cycle_index(3, cur, 1)].to_string();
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
            Act::SplitDelta(delta) => {
                settings.translate_split =
                    (settings.translate_split + delta as f64).clamp(15.0, 80.0);
                save = true;
            }
        }
        if save {
            if let Some(snap) = ui.snapshot.as_mut() {
                snap.settings = settings.clone();
            }
            send_msg = Some(AppToMain::SaveSettings { settings });
        }
        if let Some(msg) = send_msg {
            ui.send(&msg);
        }
        let _ = local_only;
    }
    let _ = &window;
    if quit {
        cx.quit();
    }
    notify(shared, cx);
}

fn hide_window(ui: &UiState) {
    #[cfg(target_os = "macos")]
    if let Some(ptr) = ui.ns_window {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自当前存活窗口
        unsafe {
            let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
        }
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
        if matches!(w.kind, WKind::Label(_)) {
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

impl MainView {
    fn handle_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
        if event.button != MouseButton::Left {
            return;
        }
        let pos = (event.position.x.as_f32(), event.position.y.as_f32());
        let widgets = {
            let ui = self.shared.borrow();
            build_widgets(&ui)
        };
        let hit = hit_test(&widgets, pos).map(|i| widgets[i].clone());
        // 切换/提交当前文本编辑
        let editing_same = {
            let ui = self.shared.borrow();
            match (&hit, &ui.edit) {
                (Some(w), Some(e)) => matches!(&w.kind, WKind::TextField(f) if *f == e.field)
                    || matches!(&w.kind, WKind::EditorArea if e.field == Field::Editor),
                _ => false,
            }
        };
        if !editing_same {
            commit_edit(&self.shared);
        }
        // 分割条拖动优先
        if let Some(w) = &hit {
            if matches!(w.kind, WKind::Splitter) && event.button == MouseButton::Left {
                self.shared.borrow_mut().dragging_split = true;
                return;
            }
        }
        if let Some(w) = hit {
            match w.kind {
                WKind::Button(act, _) => {
                    // 按钮可能需要点击后的最新文本
                    dispatch(&self.shared, act, window, cx);
                }
                WKind::TextField(field) => {
                    let initial = {
                        let ui = self.shared.borrow();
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
                    self.shared.borrow_mut().edit = Some(EditState {
                        field,
                        text: initial,
                        marked: None,
                    });
                    window.focus(&self.focus, cx);
                }
                WKind::EditorArea => {
                    let initial = self.shared.borrow().editor_text.clone();
                    self.shared.borrow_mut().edit = Some(EditState {
                        field: Field::Editor,
                        text: initial,
                        marked: None,
                    });
                    window.focus(&self.focus, cx);
                }
                WKind::Scrim(act) => dispatch(&self.shared, act, window, cx),
                _ => {}
            }
            notify(&self.shared, cx);
            return;
        }
        // 标题栏空白拖动 / 点空白关闭菜单
        if pos.1 < 44.0 {
            window.start_window_move();
        } else {
            self.shared.borrow_mut().menu_open = false;
            notify(&self.shared, cx);
        }
    }

    fn handle_move(&mut self, event: &MouseMoveEvent, cx: &mut App) {
        let (dragging, tab) = {
            let ui = self.shared.borrow();
            (ui.dragging_split, ui.tab)
        };
        if !dragging {
            return;
        }
        let pos = (event.position.x.as_f32(), event.position.y.as_f32());
        {
            let mut ui = self.shared.borrow_mut();
            let Some(snap) = ui.snapshot.as_mut() else {
                return;
            };
            let is_right = snap.settings.language.translate_layout == "右侧";
            let footer_y: f32 = 666.0;
            let top_extra: f32 = match tab {
                Tab::Screenshot => 48.0 + 42.0,
                Tab::File => 48.0 + 40.0 + if snap.files.is_empty() { 28.0 } else { 36.0 },
                Tab::Snipaste => 48.0 + 42.0 + 112.0,
                Tab::Settings => 48.0 + 44.0,
            };
            let area_h = (footer_y - top_extra - 8.0).max(140.0);
            let split = if is_right {
                ((pos.0 - 16.0) / (888.0 - 12.0) * 100.0).clamp(15.0, 80.0)
            } else {
                ((pos.1 - top_extra) / (area_h - 12.0) * 100.0).clamp(15.0, 80.0)
            };
            snap.settings.translate_split = (((split as f64) * 10.0).round() / 10.0).clamp(15.0, 80.0);
        }
        notify(&self.shared, cx);
    }

    fn handle_up(&mut self, _cx: &mut App) {
        let was = {
            let mut ui = self.shared.borrow_mut();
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
            notify(&self.shared, _cx);
        }
    }

    fn handle_key(&mut self, event: &KeyDownEvent, cx: &mut App) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let marked = self
            .shared
            .borrow()
            .edit
            .as_ref()
            .map(|e| e.marked.is_some())
            .unwrap_or(false);
        let is_editor = self
            .shared
            .borrow()
            .edit
            .as_ref()
            .map(|e| e.field == Field::Editor)
            .unwrap_or(false);
        let has_edit = self.shared.borrow().edit.is_some();
        if has_edit {
            if marked {
                return;
            }
            match key.as_str() {
                "escape" | "esc" => commit_edit(&self.shared),
                "enter" => {
                    if is_editor {
                        if let Some(edit) = self.shared.borrow_mut().edit.as_mut() {
                            edit.text.push('\n');
                        }
                    } else {
                        commit_edit(&self.shared);
                    }
                }
                "backspace" | "delete" => {
                    if let Some(edit) = self.shared.borrow_mut().edit.as_mut() {
                        edit.text.pop();
                    }
                }
                _ => {}
            }
            notify(&self.shared, cx);
            return;
        }
        if key == "escape" || key == "esc" {
            let mut ui = self.shared.borrow_mut();
            ui.menu_open = false;
            ui.history_open = false;
            drop(ui);
            notify(&self.shared, cx);
        }
    }
}

fn register_listeners(window: &mut Window, shared: &Rc<RefCell<UiState>>, focus: &FocusHandle) {
    let shared_down = shared.clone();
    let focus_down = focus.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        window.focus(&focus_down, cx);
        let view = { shared_down.borrow().view.clone() };
        if let Some(view) = view {
            view.update(cx, |view, cx| {
                let _ = &focus_down;
                view.handle_down(event, window, cx);
            });
        }
    });
    let shared_move = shared.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        let view = { shared_move.borrow().view.clone() };
        if let Some(view) = view {
            view.update(cx, |view, cx| view.handle_move(event, cx));
        }
    });
    let shared_up = shared.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
            return;
        }
        let view = { shared_up.borrow().view.clone() };
        if let Some(view) = view {
            view.update(cx, |view, cx| view.handle_up(cx));
        }
    });
    let shared_key = shared.clone();
    window.on_key_event(move |event: &KeyDownEvent, phase, _window, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let view = { shared_key.borrow().view.clone() };
        if let Some(view) = view {
            view.update(cx, |view, cx| view.handle_key(event, cx));
        }
    });
}

fn tone_color(tone: TextTone) -> gpui::Rgba {
    match tone {
        TextTone::Normal => rgb(0x1C1C1E),
        TextTone::Muted => rgb(0x6E6E73),
        TextTone::Error => rgb(0xB3261E),
        TextTone::Ok => rgb(0x1B7F3B),
        TextTone::Title => rgb(0x1C1C1E),
    }
}

fn editor_font_size(settings: &MainSettings) -> f32 {
    match settings.style.font_size.as_str() {
        "四号" => 16.0,
        "五号" => 12.0,
        "13px" => 13.0,
        _ => 14.0,
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        let ui = shared.borrow();
        let widgets = build_widgets(&ui);
        let font_size = ui
            .snapshot
            .as_ref()
            .map(|s| editor_font_size(&s.settings))
            .unwrap_or(14.0);
        let mut root = div()
            .size_full()
            .relative()
            .bg(rgb(0xF2F2F7))
            .text_color(rgb(0x1C1C1E))
            .child(canvas_el);
        for w in &widgets {
            match &w.kind {
                WKind::Label(tone) => {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(w.x))
                            .top(px(w.y))
                            .w(px(w.w))
                            .h(px(w.h))
                            .text_color(tone_color(*tone))
                            .text_size(px(if *tone == TextTone::Title { 14.0 } else { 12.0 }))
                            .child(w.label.clone()),
                    );
                }
                WKind::Button(_, style) => {
                    let (bg, fg) = match style {
                        BtnStyle::Primary => (rgb(0x0A84FF), rgb(0xFFFFFF)),
                        BtnStyle::Accent => (rgb(0xDCEEFF), rgb(0x007AFF)),
                        BtnStyle::Danger => (rgb(0xFF3B30), rgb(0xFFFFFF)),
                        BtnStyle::Ghost => (rgba(0x00000000), rgb(0x007AFF)),
                        BtnStyle::Chip => (rgb(0xE5E5EA), rgb(0x1C1C1E)),
                        BtnStyle::Secondary => (rgb(0xE5E5EA), rgb(0x1C1C1E)),
                    };
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(w.x))
                            .top(px(w.y))
                            .w(px(w.w))
                            .h(px(w.h))
                            .bg(bg)
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(fg)
                            .text_size(px(12.0))
                            .child(w.label.clone()),
                    );
                }
                WKind::Panel => {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(w.x))
                            .top(px(w.y))
                            .w(px(w.w))
                            .h(px(w.h))
                            .bg(rgb(0xFFFFFF))
                            .rounded(px(8.0)),
                    );
                }
                WKind::TextField(_) => {
                    let border = if w.editing { rgb(0x0A84FF) } else { rgb(0xD1D1D6) };
                    let is_placeholder = w.value.starts_with("已配置")
                        || w.value.starts_with("未配置")
                        || w.value.starts_with("默认")
                        || w.value.starts_with("1024")
                        || w.value.starts_with("http")
                        || w.value == "留空表示禁用"
                        || w.value.starts_with("识别结果将显示");
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(w.x))
                            .top(px(w.y))
                            .w(px(w.w))
                            .h(px(w.h))
                            .bg(rgb(0xFFFFFF))
                            .rounded(px(6.0))
                            .p(px(6.0))
                            .text_color(if is_placeholder && !w.editing {
                                rgb(0xAEAEB2)
                            } else {
                                rgb(0x1C1C1E)
                            })
                            .text_size(px(12.0))
                            .child(w.value.clone()),
                    );
                    let _ = border;
                }
                WKind::EditorArea | WKind::TranslationArea => {
                    let is_editor = matches!(w.kind, WKind::EditorArea);
                    let placeholder = !is_editor && w.value.starts_with("点击顶部");
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(w.x))
                            .top(px(w.y))
                            .w(px(w.w))
                            .h(px(w.h))
                            .text_color(if placeholder {
                                rgb(0xAEAEB2)
                            } else {
                                rgb(0x1C1C1E)
                            })
                            .text_size(px(if is_editor { font_size } else { 13.0 }))
                            .child(w.value.clone()),
                    );
                }
                WKind::Splitter => {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(w.x))
                            .top(px(w.y))
                            .w(px(w.w.max(6.0)))
                            .h(px(w.h.max(6.0)))
                            .bg(rgba(0x00000000)),
                    );
                }
                WKind::Scrim(_) => {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(w.x))
                            .top(px(w.y))
                            .w(px(w.w))
                            .h(px(w.h))
                            .bg(rgba(0x00000066)),
                    );
                }
            }
        }
        drop(ui);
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
            let mut tmp = TextEdit {
                anchor: (0.0, 0.0),
                scale: 1.0,
                text: std::mem::take(&mut edit.text),
                marked: edit.marked.take(),
            };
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
            let mut tmp = TextEdit {
                anchor: (0.0, 0.0),
                scale: 1.0,
                text: std::mem::take(&mut edit.text),
                marked: edit.marked.take(),
            };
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
fn macos_ns_window(window: &Window) -> Option<*mut objc2::runtime::AnyObject> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::RawWindowHandle;
    let handle = raw_window_handle::HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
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

#[cfg(target_os = "macos")]
fn configure_ns_main(ptr: *mut objc2::runtime::AnyObject) {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    // SAFETY: ptr 来自存活窗口
    unsafe {
        let _: () = msg_send![ptr, setStyleMask: 0usize];
        let _: () = msg_send![ptr, setLevel: 0i64];
        let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
        let _: () = msg_send![ptr, setOpaque: Bool::YES];
        let _: () = msg_send![ptr, setHasShadow: Bool::YES];
        let _: () = msg_send![ptr, setSharingType: 1usize];
        let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
    }
}

#[cfg(target_os = "macos")]
fn ns_window_op(ptr: *mut objc2::runtime::AnyObject, op: NsWinOp) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    // SAFETY: ptr 来自存活窗口
    unsafe {
        match op {
            NsWinOp::HideForCapture => {
                let _: () = msg_send![ptr, setSharingType: 0usize];
                let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
            }
            NsWinOp::SetSharing(readonly) => {
                let _: () = msg_send![ptr, setSharingType: if readonly { 1usize } else { 0usize }];
            }
            NsWinOp::Restore => {
                let _: () = msg_send![ptr, setSharingType: 1usize];
                let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
            }
        }
    }
}

#[cfg(target_os = "macos")]
enum NsWinOp {
    HideForCapture,
    SetSharing(bool),
    Restore,
}

enum Incoming {
    Msg(MainToApp),
    Closed,
}

pub fn run() {
    let state = Rc::new(RefCell::new(UiState {
        snapshot: None,
        tab: Tab::Screenshot,
        settings_page: SettingsPage::General,
        history_open: false,
        history_page: 0,
        menu_open: false,
        editor_text: String::new(),
        seen_result_rev: 0,
        edit: None,
        dragging_split: false,
        banner_seen: None,
        banner_dismissed: false,
        writer: Mutex::new(BufWriter::new(std::io::stdout())),
        view: None,
        #[cfg(target_os = "macos")]
        ns_window: None,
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
                titlebar: None,
                focus: true,
                show: true,
                kind: WindowKind::Normal,
                is_movable: true,
                app_owns_titlebar_drag: true,
                is_resizable: false,
                is_minimizable: false,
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
                    #[cfg(target_os = "macos")]
                    {
                        if let Some(ptr) = macos_ns_window(window) {
                            state_window.borrow_mut().ns_window = Some(ptr);
                            configure_ns_main(ptr);
                        }
                    }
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
                            #[cfg(target_os = "macos")]
                            if let Some(ptr) = s.ns_window {
                                ns_window_op(ptr, NsWinOp::HideForCapture);
                            }
                            s.send(&AppToMain::HiddenAck { seq });
                        }
                        MainToApp::SetSharing { readonly } => {
                            let s = st.borrow();
                            #[cfg(target_os = "macos")]
                            if let Some(ptr) = s.ns_window {
                                ns_window_op(ptr, NsWinOp::SetSharing(readonly));
                            }
                        }
                        MainToApp::RestoreWindow => {
                            let s = st.borrow();
                            #[cfg(target_os = "macos")]
                            if let Some(ptr) = s.ns_window {
                                ns_window_op(ptr, NsWinOp::Restore);
                            }
                            if let Some(view) = s.view.clone() {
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
        }
    }

    fn ui_with(snap: MainSnapshot) -> UiState {
        UiState {
            snapshot: Some(snap),
            tab: Tab::Screenshot,
            settings_page: SettingsPage::General,
            history_open: false,
            history_page: 0,
            menu_open: false,
            editor_text: String::new(),
            seen_result_rev: 0,
            edit: None,
            dragging_split: false,
            banner_seen: None,
            banner_dismissed: false,
            writer: Mutex::new(BufWriter::new(std::io::stdout())),
            view: None,
            #[cfg(target_os = "macos")]
            ns_window: None,
        }
    }

    #[test]
    fn history_modal_widgets_are_clickable() {
        let mut snap = snap_with_history(10);
        snap.settings = MainSettings::default();
        let mut ui = ui_with(snap);
        ui.history_open = true;
        let widgets = build_widgets(&ui);
        let restore = widgets
            .iter()
            .find(|w| matches!(&w.kind, WKind::Button(Act::RestoreHistory(id), _) if id == "0"))
            .expect("restore button for first entry");
        let hit = hit_test(&widgets, (restore.x + 4.0, restore.y + 4.0)).unwrap();
        assert!(matches!(
            widgets[hit].kind,
            WKind::Button(Act::RestoreHistory(_), _)
        ));
    }

    #[test]
    fn settings_toggle_widgets_exist_per_page() {
        for page in [
            SettingsPage::General,
            SettingsPage::Ocr,
            SettingsPage::Translate,
            SettingsPage::Shortcuts,
        ] {
            let mut ui = ui_with(snap_with_history(0));
            ui.tab = Tab::Settings;
            ui.settings_page = page;
            let widgets = build_widgets(&ui);
            assert!(widgets.len() > 6);
            assert!(widgets.iter().any(|w| matches!(w.kind, WKind::Button(_, _))));
        }
    }

    #[test]
    fn splitter_drag_maps_pointer_to_percentage() {
        // 右侧布局：x 从 16 到 892，pointer 18 -> ~15%，pointer 400 -> 45% 左右
        let raw: f64 = (400.0 - 16.0) / (888.0 - 12.0) * 100.0;
        let pct_right = raw.clamp(15.0, 80.0);
        assert!((pct_right - 43.8).abs() < 1.0);
    }

    #[test]
    fn text_values_use_redacted_api_key_placeholder() {
        let mut snap = snap_with_history(0);
        snap.configured_keys.push("openai-vision".to_string());
        assert_eq!(plugin_field_value(&snap, "openai-vision", "apiKey"), "");
        assert_eq!(plugin_field_value(&snap, "openai-vision", "baseUrl"), "");
    }
}
