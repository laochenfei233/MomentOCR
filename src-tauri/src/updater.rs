//! 纯 Rust 应用内更新：读取 latest.json、校验 minisign 签名、下载并启动平台安装。
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;

pub const ENDPOINT: &str =
    "https://github.com/laochenfei233/MomentOCR/releases/latest/download/latest.json";
/// 与 tauri.conf.json 中 updater.pubkey 保持一致（base64 编码的 minisign 公钥文本）
pub const PUBKEY_B64: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEQ1NTUwODQ4Qzg5Q0NFNkYKUldSdnpweklTQWhWMWZjYm5GSnBRVCsxcVBDK0RDYitBUm53VkN1TENzK0h1d1JNVVZmZkt5SGYK";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: String,
    pub pub_date: String,
    pub url: String,
    pub signature: String,
}

#[derive(Deserialize)]
struct LatestJson {
    version: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    pub_date: String,
    platforms: std::collections::HashMap<String, PlatformEntry>,
}

#[derive(Deserialize)]
struct PlatformEntry {
    signature: String,
    url: String,
}

pub fn platform_key() -> Result<&'static str, String> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Ok("windows-x86_64");
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Ok("darwin-aarch64");
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return Ok("darwin-x86_64");
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Ok("linux-x86_64");
    #[allow(unreachable_code)]
    Err("当前平台不支持应用内更新".to_string())
}

pub async fn check(current_version: &str) -> Result<Option<UpdateInfo>, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("moment-ocr/{}", current_version))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(ENDPOINT)
        .send()
        .await
        .map_err(|e| format!("检查更新失败：{e}"))?;
    let status = response.status();
    let text = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("检查更新失败 ({status}): {text}"));
    }
    let latest: LatestJson = serde_json::from_str(&text)
        .map_err(|e| format!("解析更新信息失败：{e}"))?;
    let current = semver::Version::parse(current_version)
        .map_err(|e| format!("当前版本号无效：{e}"))?;
    let remote = semver::Version::parse(&latest.version)
        .map_err(|e| format!("更新版本号无效：{e}"))?;
    if remote <= current {
        return Ok(None);
    }
    let key = platform_key()?;
    let Some(entry) = latest.platforms.get(key) else {
        return Err(format!("更新清单缺少当前平台 {key} 的产物"));
    };
    Ok(Some(UpdateInfo {
        version: latest.version,
        notes: latest.notes,
        pub_date: latest.pub_date,
        url: entry.url.clone(),
        signature: entry.signature.clone(),
    }))
}

pub fn decode_public_key(pubkey_b64: &str) -> Result<PublicKey, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(pubkey_b64.trim())
        .map_err(|e| format!("公钥解码失败：{e}"))?;
    let text = String::from_utf8(bytes).map_err(|e| format!("公钥编码无效：{e}"))?;
    PublicKey::decode(&text).map_err(|e| format!("公钥解析失败：{e}"))
}

fn decode_signature(signature: &str) -> Result<Signature, String> {
    use base64::Engine;
    let trimmed = signature.trim();
    let text = match base64::engine::general_purpose::STANDARD.decode(trimmed) {
        Ok(bytes) => String::from_utf8(bytes).unwrap_or_else(|_| trimmed.to_string()),
        Err(_) => trimmed.to_string(),
    };
    Signature::decode(&text).map_err(|e| format!("签名解析失败：{e}"))
}

pub fn verify_bytes(bytes: &[u8], signature_b64: &str, pubkey_b64: &str) -> Result<(), String> {
    let public_key = decode_public_key(pubkey_b64)?;
    let signature = decode_signature(signature_b64)?;
    public_key
        .verify(bytes, &signature, true)
        .map_err(|e| format!("更新包签名校验失败：{e}"))
}

pub async fn download_and_verify(
    info: &UpdateInfo,
    mut progress: impl FnMut(u64, Option<u64>) + Send,
) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("moment-ocr/{}", info.version))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(&info.url)
        .send()
        .await
        .map_err(|e| format!("下载更新失败：{e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("下载更新失败 ({status})"));
    }
    let total = response.content_length();
    let mut bytes = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut response = response;
    while let Some(chunk) = response.chunk().await.map_err(|e| format!("下载更新中断：{e}"))? {
        bytes.extend_from_slice(&chunk);
        progress(bytes.len() as u64, total);
    }
    verify_bytes(&bytes, &info.signature, PUBKEY_B64)?;
    Ok(bytes)
}

/// 把已校验的更新包交给平台安装；成功后调用方应退出进程。
pub fn launch_install(bytes: &[u8], version: &str) -> Result<(), String> {
    install_platform(bytes, version)
}

#[cfg(windows)]
fn install_platform(bytes: &[u8], version: &str) -> Result<(), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;

    let dir = std::env::temp_dir();
    let path = dir.join(format!("MomentOCR-{version}-update.exe"));
    std::fs::write(&path, bytes).map_err(|e| format!("写入更新包失败：{e}"))?;
    let file = HSTRING::from(path.to_string_lossy().to_string());
    let params = HSTRING::from("/P /UPDATE /R");
    let result = unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            None,
            SW_SHOW,
        )
    };
    if (result.0 as isize) <= 32 {
        return Err(format!("启动安装程序失败（ShellExecute={}）", result.0 as isize));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_platform(bytes: &[u8], version: &str) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let app = current
        .ancestors()
        .find(|p| p.extension().map(|e| e == "app").unwrap_or(false))
        .ok_or_else(|| "找不到当前 .app 包".to_string())?
        .to_path_buf();
    let temp = std::env::temp_dir().join(format!("momentocr-update-{version}"));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let archive_path = temp.join("update.tar.gz");
    std::fs::write(&archive_path, bytes).map_err(|e| e.to_string())?;
    let decoder = flate2::read::GzDecoder::new(std::fs::File::open(&archive_path).map_err(|e| e.to_string())?);
    let mut archive = tar::Archive::new(decoder);
    archive.unpack(&temp).map_err(|e| format!("解压更新包失败：{e}"))?;
    let new_app = std::fs::read_dir(&temp)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().map(|e| e == "app").unwrap_or(false))
        .ok_or_else(|| "更新包内没有 .app".to_string())?;
    let backup = app.with_extension("app.old");
    let _ = std::fs::remove_dir_all(&backup);
    std::fs::rename(&app, &backup).map_err(|e| format!("替换旧应用失败：{e}"))?;
    if let Err(e) = std::fs::rename(&new_app, &app) {
        let _ = std::fs::rename(&backup, &app);
        return Err(format!("替换新应用失败：{e}"));
    }
    let _ = std::process::Command::new("open").arg("-n").arg(&app).spawn();
    Ok(())
}

#[cfg(target_os = "linux")]
fn install_platform(bytes: &[u8], _version: &str) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = std::env::var_os("APPIMAGE")
        .map(std::path::PathBuf::from)
        .unwrap_or(current);
    let temp = target.with_extension("new");
    std::fs::write(&temp, bytes).map_err(|e| format!("写入更新包失败：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755));
    }
    std::fs::rename(&temp, &target).map_err(|e| format!("替换应用失败：{e}"))?;
    let _ = std::process::Command::new(&target).spawn();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_signature() {
        let err = verify_bytes(b"data", "not-a-signature", PUBKEY_B64).unwrap_err();
        assert!(err.contains("签名"), "{err}");
    }

    #[test]
    fn platform_key_exists() {
        assert!(platform_key().is_ok());
    }
}
