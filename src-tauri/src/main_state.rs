use crate::snipaste;
use once_cell::sync::Lazy;
use overlay_proto::{
    Feedback, HistoryEntry, LongResultInfo, MainSettings, MainSnapshot, PluginMeta,
};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

struct Runtime {
    processing: bool,
    result_text: String,
    result_rev: u64,
    result_error: Option<String>,
    result_language: String,
    result_confidence: f64,
    translation: String,
    translation_feedback: Option<Feedback>,
    files: Vec<String>,
    update_phase: String,
    update_version: Option<String>,
    update_percent: i32,
    update_message: Option<String>,
    shortcut_issues: Vec<Feedback>,
    banner: Option<Feedback>,
    permission_prompt: Option<String>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            processing: false,
            result_text: String::new(),
            result_rev: 0,
            result_error: None,
            result_language: "auto".to_string(),
            result_confidence: 0.0,
            translation: String::new(),
            translation_feedback: None,
            files: Vec::new(),
            update_phase: "idle".to_string(),
            update_version: None,
            update_percent: -1,
            update_message: None,
            shortcut_issues: Vec::new(),
            banner: None,
            permission_prompt: None,
        }
    }
}

static SETTINGS: Lazy<Mutex<MainSettings>> = Lazy::new(|| Mutex::new(MainSettings::default()));
static HISTORY: Lazy<Mutex<Vec<HistoryEntry>>> = Lazy::new(|| Mutex::new(Vec::new()));
static RUNTIME: Lazy<Mutex<Runtime>> = Lazy::new(|| Mutex::new(Runtime::default()));

fn state_dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join("gpui-main"))
}

fn write_private(path: &PathBuf, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, data).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn init(app: &AppHandle) {
    let Some(dir) = state_dir(app) else {
        return;
    };
    if let Ok(text) = std::fs::read_to_string(dir.join("settings.json")) {
        if let Ok(parsed) = serde_json::from_str::<MainSettings>(&text) {
            if let Ok(mut guard) = SETTINGS.lock() {
                *guard = parsed;
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("history.json")) {
        if let Ok(parsed) = serde_json::from_str::<Vec<HistoryEntry>>(&text) {
            if let Ok(mut guard) = HISTORY.lock() {
                *guard = parsed;
            }
        }
    }
}

pub fn legacy_needed(app: &AppHandle) -> bool {
    let Some(dir) = state_dir(app) else {
        return false;
    };
    !dir.join("migrated.flag").exists() && !dir.join("settings.json").exists()
}

pub fn import_legacy(app: &AppHandle, payload: &str) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(payload).map_err(|e| format!("迁移数据解析失败: {e}"))?;
    let settings: MainSettings = serde_json::from_value(
        value.get("settings").cloned().unwrap_or_default(),
    )
    .unwrap_or_default();
    let history: Vec<HistoryEntry> = serde_json::from_value(
        value.get("history").cloned().unwrap_or_default(),
    )
    .unwrap_or_default();
    *SETTINGS.lock().map_err(|_| "设置锁损坏".to_string())? = settings.clone();
    *HISTORY.lock().map_err(|_| "历史锁损坏".to_string())? = history.clone();
    let dir = state_dir(app).ok_or_else(|| "无法定位应用数据目录".to_string())?;
    write_private(
        &dir.join("settings.json"),
        serde_json::to_string_pretty(&settings)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )?;
    write_private(
        &dir.join("history.json"),
        serde_json::to_string_pretty(&history)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )?;
    write_private(&dir.join("migrated.flag"), b"1")?;
    Ok(())
}

pub fn settings() -> MainSettings {
    SETTINGS
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn save_history(app: &AppHandle, history: &[HistoryEntry]) {
    if let Some(dir) = state_dir(app) {
        if let Ok(text) = serde_json::to_string_pretty(history) {
            let _ = write_private(&dir.join("history.json"), text.as_bytes());
        }
    }
}

fn merge_settings(existing: &MainSettings, incoming: &mut MainSettings) {
    for (pid, value) in incoming.plugin_settings.iter_mut() {
        let Some(new_obj) = value.as_object_mut() else {
            continue;
        };
        let old_key = existing
            .plugin_settings
            .get(pid)
            .and_then(|v| v.get("apiKey"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let new_key = new_obj.get("apiKey").and_then(|v| v.as_str()).unwrap_or("");
        if new_key.is_empty() && !old_key.is_empty() {
            new_obj.insert("apiKey".to_string(), serde_json::Value::String(old_key.to_string()));
        }
        // 合并旧字段：前端可能只提交部分键
        if let Some(old_obj) = existing.plugin_settings.get(pid).and_then(|v| v.as_object()) {
            for (k, v) in old_obj {
                new_obj.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
    incoming.translate_split = incoming.translate_split.clamp(15.0, 80.0);
}

/// 保存设置：保留已有非空 apiKey（前端快照里密钥被脱敏为空串），并持久化
pub fn save_settings(app: &AppHandle, mut incoming: MainSettings) -> MainSettings {
    let existing = settings();
    merge_settings(&existing, &mut incoming);
    if let Ok(mut guard) = SETTINGS.lock() {
        *guard = incoming.clone();
    }
    if let Some(dir) = state_dir(app) {
        if let Ok(text) = serde_json::to_string_pretty(&incoming) {
            let _ = write_private(&dir.join("settings.json"), text.as_bytes());
        }
    }
    incoming
}

fn redact(mut settings: MainSettings) -> MainSettings {
    for (_, v) in settings.plugin_settings.iter_mut() {
        if let Some(obj) = v.as_object_mut() {
            if obj.contains_key("apiKey") {
                obj.insert("apiKey".to_string(), serde_json::Value::String(String::new()));
            }
        }
    }
    settings
}

fn configured_keys(settings: &MainSettings) -> Vec<String> {
    let mut out = Vec::new();
    for (pid, v) in &settings.plugin_settings {
        if let Some(key) = v.get("apiKey").and_then(|k| k.as_str()) {
            if !key.is_empty() {
                out.push(pid.clone());
            }
        }
    }
    out
}

pub fn ocr_plugins() -> Vec<PluginMeta> {
    let mk = |id: &str, name: &str, base: Option<&str>, model: Option<&str>| PluginMeta {
        id: id.to_string(),
        name: name.to_string(),
        kind: "ocr".to_string(),
        default_base_url: base.map(|s| s.to_string()),
        default_model: model.map(|s| s.to_string()),
    };
    vec![
        mk("paddle-ocr", "PaddleOCR", None, None),
        mk("rapid-ocr", "RapidOCR", None, None),
        mk("indra-ocr", "Indra OCR", None, None),
        mk(
            "openai-vision",
            "OpenAI GPT",
            Some("https://api.openai.com/v1"),
            Some("gpt-4o"),
        ),
        mk(
            "qwen-vision",
            "通义千问VL",
            Some("https://trial.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"),
            Some("qwen-vl-max"),
        ),
        mk(
            "zhipu-vision",
            "智谱GLM",
            Some("https://open.bigmodel.cn/api/paas/v4"),
            Some("glm-4v"),
        ),
        mk(
            "doubao-vision",
            "豆包视觉",
            Some("https://ark.cn-beijing.volces.com/api/v3"),
            Some("doubao-vision-pro-32k"),
        ),
        mk(
            "gemini-vision",
            "Gemini",
            Some("https://generativelanguage.googleapis.com/v1beta/openai"),
            Some("gemini-1.5-flash"),
        ),
        mk(
            "mimo-vision",
            "MiMo 视觉",
            Some("https://api.xiaomimimo.com/v1"),
            None,
        ),
        mk(
            "claude-vision",
            "Claude 视觉",
            Some("https://api.anthropic.com/v1"),
            Some("claude-sonnet-4-5"),
        ),
        mk(
            "local-llm",
            "本地LLM",
            Some("http://localhost:11434"),
            Some("llava"),
        ),
    ]
}

pub fn translation_plugins() -> Vec<PluginMeta> {
    let mk = |id: &str, name: &str, base: Option<&str>, model: Option<&str>| PluginMeta {
        id: id.to_string(),
        name: name.to_string(),
        kind: "translation".to_string(),
        default_base_url: base.map(|s| s.to_string()),
        default_model: model.map(|s| s.to_string()),
    };
    vec![
        mk("google-translate", "Google翻译", None, None),
        mk("openai-translate", "OpenAI 翻译", Some("https://api.openai.com/v1"), Some("gpt-4o")),
        mk(
            "qwen-translate",
            "通义千问翻译",
            Some("https://trial.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"),
            Some("qwen-turbo"),
        ),
        mk(
            "zhipu-translate",
            "智谱清言翻译",
            Some("https://open.bigmodel.cn/api/paas/v4"),
            Some("glm-4-flash"),
        ),
        mk(
            "doubao-translate",
            "豆包翻译",
            Some("https://ark.cn-beijing.volces.com/api/v3"),
            Some("doubao-pro-32k"),
        ),
        mk(
            "gemini-translate",
            "Gemini 翻译",
            Some("https://generativelanguage.googleapis.com/v1beta/openai"),
            Some("gemini-1.5-flash"),
        ),
        mk("mimo-translate", "MiMo 翻译", Some("https://api.xiaomimimo.com/v1"), Some("")),
        mk(
            "deepseek-translate",
            "DeepSeek 翻译",
            Some("https://api.deepseek.com/v1"),
            Some("deepseek-chat"),
        ),
        mk(
            "claude-translate",
            "Claude 翻译",
            Some("https://api.anthropic.com/v1"),
            Some("claude-sonnet-4-5"),
        ),
        mk("hymt-translate", "腾讯 HY-MT 翻译", None, None),
    ]
}

pub fn build_snapshot() -> MainSnapshot {
    let raw_settings = settings();
    let configured = configured_keys(&raw_settings);
    let rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    let long_result = crate::scroll_capture::preview_result_data().ok().map(|r| LongResultInfo {
        width: r.width,
        height: r.height,
        frames: r.frames,
    });
    MainSnapshot {
        settings: redact(raw_settings),
        configured_keys: configured,
        history: HISTORY.lock().map(|h| h.clone()).unwrap_or_default(),
        processing: rt.processing,
        result_text: rt.result_text.clone(),
        result_rev: rt.result_rev,
        result_error: rt.result_error.clone(),
        result_language: rt.result_language.clone(),
        result_confidence: rt.result_confidence,
        translation: rt.translation.clone(),
        translation_feedback: rt.translation_feedback.clone(),
        files: rt.files.clone(),
        update_phase: rt.update_phase.clone(),
        update_version: rt.update_version.clone(),
        update_percent: rt.update_percent,
        update_message: rt.update_message.clone(),
        last_shot_path: snipaste::SnipasteManager::get_last_screenshot(),
        long_result,
        ocr_plugins: ocr_plugins(),
        translation_plugins: translation_plugins(),
        shortcut_issues: rt.shortcut_issues.clone(),
        banner: rt.banner.clone(),
        permission_prompt: rt.permission_prompt.clone(),
    }
}

// ===== Runtime 更新辅助 =====

pub fn set_banner(banner: Option<Feedback>) {
    if let Ok(mut rt) = RUNTIME.lock() {
        rt.banner = banner;
    }
}

pub fn set_permission_prompt(prompt: Option<String>) {
    if let Ok(mut rt) = RUNTIME.lock() {
        rt.permission_prompt = prompt;
    }
}

pub fn set_processing(app: &AppHandle, processing: bool) {
    if let Ok(mut rt) = RUNTIME.lock() {
        rt.processing = processing;
    }
    crate::gpui_main::broadcast(app);
}

fn push_history_capped(history: &mut Vec<HistoryEntry>, entry: HistoryEntry) {
    history.insert(0, entry);
    history.truncate(100);
}

pub fn record_ocr_success(app: &AppHandle, text: String) -> bool {
    let success = !text.starts_with("错误") && !text.starts_with("未知");
    let auto_copy;
    {
        let mut rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
        rt.processing = false;
        rt.result_rev += 1;
        rt.translation.clear();
        rt.translation_feedback = None;
        if success {
            rt.result_text = text.clone();
            rt.result_error = None;
            rt.result_language = "auto".to_string();
            rt.result_confidence = 0.0;
        } else {
            rt.result_error = Some(text.clone());
        }
    }
    if success {
        let entry = HistoryEntry {
            id: chrono::Utc::now().timestamp_millis().to_string(),
            timestamp: chrono::Utc::now().timestamp_millis(),
            data: text.clone(),
        };
        let history = {
            let mut guard = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
            push_history_capped(&mut guard, entry);
            guard.clone()
        };
        save_history(app, &history);
    }
    auto_copy = settings().after_recognize.auto_copy && success;
    crate::gpui_main::broadcast(app);
    auto_copy
}

pub fn record_ocr_error(app: &AppHandle, message: String) {
    if let Ok(mut rt) = RUNTIME.lock() {
        rt.processing = false;
        rt.result_error = Some(message);
    }
    crate::gpui_main::broadcast(app);
}

pub fn record_translation(
    app: &AppHandle,
    result: Result<String, String>,
    target: &str,
) {
    if let Ok(mut rt) = RUNTIME.lock() {
        match result {
            Ok(text) if !text.trim().is_empty() => {
                rt.translation = text;
                rt.translation_feedback = Some(Feedback {
                    ok: true,
                    message: format!("翻译完成（→{target}）"),
                });
            }
            Ok(_) => {
                rt.translation_feedback = Some(Feedback {
                    ok: false,
                    message: "翻译返回为空".to_string(),
                });
            }
            Err(e) => {
                rt.translation_feedback = Some(Feedback {
                    ok: false,
                    message: format!("翻译失败：{e}"),
                });
            }
        }
    }
    crate::gpui_main::broadcast(app);
}

pub fn set_files(app: &AppHandle, files: Vec<String>) {
    if let Ok(mut rt) = RUNTIME.lock() {
        rt.files = files;
    }
    crate::gpui_main::broadcast(app);
}

pub fn restore_history(app: &AppHandle, id: &str) {
    let entry = HISTORY
        .lock()
        .ok()
        .and_then(|h| h.iter().find(|e| e.id == id).cloned());
    if let Some(entry) = entry {
        if let Ok(mut rt) = RUNTIME.lock() {
            rt.result_text = entry.data;
            rt.result_rev += 1;
            rt.result_error = None;
            rt.translation.clear();
            rt.translation_feedback = None;
        }
        crate::gpui_main::broadcast(app);
    }
}

pub fn clear_history(app: &AppHandle) {
    if let Ok(mut h) = HISTORY.lock() {
        h.clear();
    }
    save_history(app, &[]);
    crate::gpui_main::broadcast(app);
}

pub fn set_update(
    app: &AppHandle,
    phase: &str,
    version: Option<String>,
    percent: i32,
    message: Option<String>,
) {
    if let Ok(mut rt) = RUNTIME.lock() {
        rt.update_phase = phase.to_string();
        if version.is_some() {
            rt.update_version = version;
        }
        rt.update_percent = percent;
        rt.update_message = message;
    }
    crate::gpui_main::broadcast(app);
}

pub fn update_fields() -> (String, Option<String>, i32, Option<String>) {
    RUNTIME
        .lock()
        .map(|rt| {
            (
                rt.update_phase.clone(),
                rt.update_version.clone(),
                rt.update_percent,
                rt.update_message.clone(),
            )
        })
        .unwrap_or_else(|_| ("idle".to_string(), None, -1, None))
}

pub fn set_shortcut_issues(issues: Vec<Feedback>) {
    if let Ok(mut rt) = RUNTIME.lock() {
        rt.shortcut_issues = issues;
    }
}

pub fn plugin_config(settings: &MainSettings, plugin_id: &str) -> serde_json::Map<String, serde_json::Value> {
    settings
        .plugin_settings
        .get(plugin_id)
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default()
}

fn google_code(target: &str) -> &'static str {
    match target {
        "中文" => "zh-CN",
        "英文" => "en",
        "日文" => "ja",
        "韩文" => "ko",
        "法文" => "fr",
        "德文" => "de",
        "俄文" => "ru",
        "西班牙文" => "es",
        "葡萄牙文" => "pt",
        "阿拉伯文" => "ar",
        _ => "zh-CN",
    }
}

/// 按当前设置分派 OCR 引擎（与前端 plugins/index.ts 行为一致）
pub async fn run_ocr(app: &AppHandle, engine_id: &str, image_path: &str, settings: &MainSettings) -> String {
    let cfg = plugin_config(settings, engine_id);
    let get = |k: &str| {
        cfg.get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let plugin = ocr_plugins().into_iter().find(|p| p.id == engine_id);
    let api_key = get("apiKey");
    let model = {
        let m = get("model");
        if m.is_empty() {
            plugin
                .as_ref()
                .and_then(|p| p.default_model.clone())
                .unwrap_or_default()
        } else {
            m
        }
    };
    let base_url = {
        let b = get("baseUrl");
        if b.is_empty() {
            plugin
                .as_ref()
                .and_then(|p| p.default_base_url.clone())
                .unwrap_or_default()
        } else {
            b
        }
    };
    let endpoint = {
        let e = get("endpoint");
        if e.is_empty() {
            plugin
                .as_ref()
                .and_then(|p| p.default_base_url.clone())
                .unwrap_or_else(|| "http://localhost:11434".to_string())
        } else {
            e
        }
    };
    let max_tokens: u32 = get("maxTokens").parse().unwrap_or(1024);
    let image = image_path.to_string();
    let result: Result<String, String> = match engine_id {
        "paddle-ocr" => crate::ocr_paddleocr(app.clone(), image).await,
        "rapid-ocr" => crate::ocr_rapidocr(app.clone(), image).await,
        "indra-ocr" => crate::ocr_indra(app.clone(), image).await,
        "local-llm" => {
            if model.is_empty() {
                Err("本地LLM未选择模型".to_string())
            } else {
                crate::ocr_ollama(app.clone(), endpoint, model, image).await
            }
        }
        "openai-vision" => {
            if api_key.is_empty() {
                Err("未配置OpenAI API Key".to_string())
            } else {
                crate::ocr_openai(app.clone(), api_key, image, model, max_tokens).await
            }
        }
        "claude-vision" => {
            if api_key.is_empty() {
                Err("未配置 Claude API Key".to_string())
            } else {
                crate::ocr_claude(app.clone(), base_url, api_key, model, image, max_tokens).await
            }
        }
        "qwen-vision" | "zhipu-vision" | "doubao-vision" | "gemini-vision" | "mimo-vision" => {
            if api_key.is_empty() {
                Err(format!("未配置{engine_id} API Key"))
            } else {
                crate::ocr_custom_vision(app.clone(), base_url, api_key, model, image, max_tokens)
                    .await
            }
        }
        other => Err(format!("未知引擎: {other}")),
    };
    match result {
        Ok(text) => text,
        Err(e) => {
            if e.starts_with("错误") {
                e
            } else {
                format!("错误：{e}")
            }
        }
    }
}

/// 按当前设置分派翻译服务（与 App.tsx handleTranslate 行为一致）
pub async fn run_translate(
    app: &AppHandle,
    engine_id: &str,
    text: &str,
    target_name: &str,
    settings: &MainSettings,
) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("请先识别文字".to_string());
    }
    let cfg = plugin_config(settings, engine_id);
    let get = |k: &str| {
        cfg.get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let plugin = translation_plugins().into_iter().find(|p| p.id == engine_id);
    let api_key = get("apiKey");
    let base_url = {
        let b = get("baseUrl");
        if b.is_empty() {
            plugin
                .as_ref()
                .and_then(|p| p.default_base_url.clone())
                .unwrap_or_default()
        } else {
            b
        }
    };
    let model = {
        let m = get("model");
        if m.is_empty() {
            plugin
                .as_ref()
                .and_then(|p| p.default_model.clone())
                .unwrap_or_default()
        } else {
            m
        }
    };
    let result: Result<String, String> = match engine_id {
        "google-translate" => {
            crate::translate_google(text.to_string(), google_code(target_name).to_string()).await
        }
        "hymt-translate" => {
            crate::translate_hymt(app.clone(), text.to_string(), target_name.to_string()).await
        }
        "claude-translate" => {
            if api_key.is_empty() {
                Err("错误：未配置翻译 API Key".to_string())
            } else {
                crate::translate_claude(
                    base_url,
                    api_key,
                    model,
                    text.to_string(),
                    target_name.to_string(),
                )
                .await
            }
        }
        _ => {
            if plugin.is_none() {
                Err(format!("未知翻译服务: {engine_id}"))
            } else if api_key.is_empty() {
                Err("错误：未配置翻译 API Key".to_string())
            } else if base_url.is_empty() {
                Err(format!("错误：缺少 baseUrl ({engine_id})"))
            } else if model.is_empty() {
                Err("错误：未选择模型，请在设置中拉取模型列表后选择".to_string())
            } else {
                crate::translate_custom(
                    base_url,
                    api_key,
                    model,
                    text.to_string(),
                    target_name.to_string(),
                )
                .await
            }
        }
    };
    result.map_err(|e| {
        if e.starts_with("错误") || e.starts_with("未知") {
            e
        } else {
            format!("错误：{e}")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_match_old_store_defaults() {
        let s = MainSettings::default();
        assert_eq!(s.active_ocr_plugin, "rapid-ocr");
        assert_eq!(s.active_translation_plugin, "google-translate");
        assert_eq!(s.language.translate_target, "中文");
        assert_eq!(s.language.translate_layout, "下方");
        assert_eq!(s.shortcuts.screenshot, "CmdOrCtrl+Shift+S");
        assert_eq!(s.translate_split, 42.0);
    }

    #[test]
    fn ocr_plugins_carry_default_base_url_and_model() {
        let plugins = ocr_plugins();
        let get = |id: &str| plugins.iter().find(|p| p.id == id).unwrap();
        for (id, base, model) in [
            ("openai-vision", "https://api.openai.com/v1", "gpt-4o"),
            ("qwen-vision", "https://trial.cn-beijing.maas.aliyuncs.com/compatible-mode/v1", "qwen-vl-max"),
            ("zhipu-vision", "https://open.bigmodel.cn/api/paas/v4", "glm-4v"),
            ("doubao-vision", "https://ark.cn-beijing.volces.com/api/v3", "doubao-vision-pro-32k"),
            ("gemini-vision", "https://generativelanguage.googleapis.com/v1beta/openai", "gemini-1.5-flash"),
            ("mimo-vision", "https://api.xiaomimimo.com/v1", ""),
        ] {
            let p = get(id);
            assert_eq!(p.default_base_url.as_deref(), Some(base), "{id} base");
            assert_eq!(p.default_model.as_deref().unwrap_or(""), model, "{id} model");
        }
    }

    #[test]
    fn redact_clears_api_keys_and_configured_lists_them() {
        let mut s = MainSettings::default();
        let mut obj = serde_json::Map::new();
        obj.insert("apiKey".to_string(), serde_json::Value::String("sk-test".to_string()));
        s.plugin_settings.insert(
            "openai-vision".to_string(),
            serde_json::Value::Object(obj),
        );
        assert_eq!(configured_keys(&s), vec!["openai-vision".to_string()]);
        let r = redact(s);
        assert_eq!(r.plugin_settings["openai-vision"]["apiKey"], "");
    }

    #[test]
    fn plugin_lists_cover_ocr_and_translation_engines() {
        assert_eq!(ocr_plugins().len(), 11);
        assert_eq!(translation_plugins().len(), 10);
        assert!(ocr_plugins().iter().all(|p| p.kind == "ocr"));
        assert!(translation_plugins().iter().all(|p| p.kind == "translation"));
    }

    #[test]
    fn google_target_codes_cover_ui_languages() {
        assert_eq!(google_code("中文"), "zh-CN");
        assert_eq!(google_code("英文"), "en");
        assert_eq!(google_code("日文"), "ja");
        assert_eq!(google_code("未知"), "zh-CN");
    }
    #[test]
    fn merge_settings_preserves_redacted_api_key_and_old_fields() {
        let mut existing = MainSettings::default();
        let mut obj = serde_json::Map::new();
        obj.insert("apiKey".to_string(), serde_json::Value::String("sk-old".to_string()));
        obj.insert("baseUrl".to_string(), serde_json::Value::String("https://old".to_string()));
        existing.plugin_settings.insert(
            "openai-vision".to_string(),
            serde_json::Value::Object(obj),
        );
        let mut incoming = MainSettings::default();
        let mut new_obj = serde_json::Map::new();
        new_obj.insert("apiKey".to_string(), serde_json::Value::String(String::new()));
        new_obj.insert("model".to_string(), serde_json::Value::String("gpt-4o-mini".to_string()));
        incoming.plugin_settings.insert(
            "openai-vision".to_string(),
            serde_json::Value::Object(new_obj),
        );
        incoming.translate_split = 99.0;
        merge_settings(&existing, &mut incoming);
        let merged = &incoming.plugin_settings["openai-vision"];
        assert_eq!(merged["apiKey"], "sk-old");
        assert_eq!(merged["baseUrl"], "https://old");
        assert_eq!(merged["model"], "gpt-4o-mini");
        assert_eq!(incoming.translate_split, 80.0);
    }

    #[test]
    fn history_is_capped_at_100_newest_first() {
        let mut history = Vec::new();
        for i in 0..105 {
            push_history_capped(
                &mut history,
                HistoryEntry {
                    id: i.to_string(),
                    timestamp: i,
                    data: format!("entry-{i}"),
                },
            );
        }
        assert_eq!(history.len(), 100);
        assert_eq!(history[0].id, "104");
        assert_eq!(history[99].id, "5");
    }

}
