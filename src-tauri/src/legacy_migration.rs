//! 旧 WebView localStorage 迁移：读取 Chromium LevelDB（.ldb/.log）+ Snappy，
//! 提取 moment-ocr-settings / moment-ocr-history 并写入 gpui-main。
use crate::host::Host;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const LOG_BLOCK: usize = 32768;

pub fn try_migrate(host: &Host) -> Result<bool, String> {
    let dir = host.data_dir().join("gpui-main");
    if dir.join("migrated.flag").exists() || dir.join("settings.json").exists() {
        return Ok(false);
    }
    let Some(leveldb) = find_leveldb_dir() else {
        return Ok(false);
    };
    let entries = read_all_entries(&leveldb)?;
    let mut settings_text: Option<(u64, String)> = None;
    let mut history_text: Option<(u64, String)> = None;
    for (seq, key, value) in entries {
        let key_str = String::from_utf8_lossy(&key);
        let target = if key_str.contains("moment-ocr-settings") {
            Some(&mut settings_text)
        } else if key_str.contains("moment-ocr-history") {
            Some(&mut history_text)
        } else {
            None
        };
        let Some(slot) = target else { continue };
        if slot.as_ref().map(|(s, _)| seq > *s).unwrap_or(true) {
            if let Ok(text) = decode_local_storage_value(&value) {
                *slot = Some((seq, text));
            }
        }
    }
    let Some((_, settings_raw)) = settings_text else {
        return Ok(false);
    };
    let settings_json: Value = serde_json::from_str(&settings_raw)
        .map_err(|e| format!("旧设置解析失败：{e}"))?;
    let settings = settings_json.get("state").cloned().unwrap_or(settings_json);
    let history = history_text
        .and_then(|(_, raw)| serde_json::from_str::<Value>(&raw).ok())
        .map(|v| {
            let state = v.get("state").cloned().unwrap_or(v);
            state.get("history").cloned().unwrap_or_else(|| json!([]))
        })
        .unwrap_or_else(|| json!([]));
    let history = match history {
        Value::Array(mut items) => {
            items.truncate(100);
            Value::Array(items)
        }
        other => other,
    };
    let payload = json!({ "settings": settings, "history": history }).to_string();
    crate::main_state::import_legacy(host, &payload)?;
    Ok(true)
}

fn find_leveldb_dir() -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(d) = dirs::data_local_dir() {
        roots.push(d.join("com.momentocr.app"));
    }
    if let Some(d) = dirs::data_dir() {
        roots.push(d.join("com.momentocr.app"));
    }
    for root in roots {
        let candidates = [
            root.join("EBWebView/Default/Local Storage/leveldb"),
            root.join("WebView2/Default/Local Storage/leveldb"),
        ];
        for c in candidates {
            if c.is_dir() {
                return Some(c);
            }
        }
    }
    None
}

fn read_all_entries(dir: &Path) -> Result<Vec<(u64, Vec<u8>, Vec<u8>)>, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e == "ldb" || e == "log")
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    let mut latest: HashMap<Vec<u8>, (u64, Vec<u8>)> = HashMap::new();
    for file in files {
        let entries = if file.extension().and_then(|e| e.to_str()) == Some("log") {
            read_log(&file).unwrap_or_default()
        } else {
            read_table(&file).unwrap_or_default()
        };
        for (seq, key, value) in entries {
            if let Some((old_seq, _)) = latest.get(&key) {
                if *old_seq >= seq {
                    continue;
                }
            }
            latest.insert(key, (seq, value));
        }
    }
    Ok(latest
        .into_iter()
        .map(|(k, (seq, v))| (seq, k, v))
        .collect())
}

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut value = 0u64;
    loop {
        let byte = *data.get(*pos)?;
        *pos += 1;
        value |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

fn snappy_decompress(data: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    let expected = read_varint(data, &mut pos)? as usize;
    let mut out = Vec::with_capacity(expected);
    while pos < data.len() {
        let tag = data[pos];
        pos += 1;
        match tag & 3 {
            0 => {
                let mut len = (tag >> 2) as usize;
                if len < 60 {
                    len += 1;
                } else {
                    let extra = len - 59;
                    if pos + extra > data.len() {
                        return None;
                    }
                    len = 0;
                    for i in 0..extra {
                        len |= (data[pos + i] as usize) << (8 * i);
                    }
                    pos += extra;
                    len += 1;
                }
                if pos + len > data.len() {
                    return None;
                }
                out.extend_from_slice(&data[pos..pos + len]);
                pos += len;
            }
            1 => {
                let len = 4 + ((tag >> 2) & 7) as usize;
                let off = (((tag & 0xe0) as usize) << 3) | (*data.get(pos)? as usize);
                pos += 1;
                copy_back(&mut out, off, len)?;
            }
            2 => {
                let len = 1 + (tag >> 2) as usize;
                let off = u16::from_le_bytes([*data.get(pos)?, *data.get(pos + 1)?]) as usize;
                pos += 2;
                copy_back(&mut out, off, len)?;
            }
            _ => {
                let len = 1 + (tag >> 2) as usize;
                let bytes = data.get(pos..pos + 4)?;
                let off = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
                pos += 4;
                copy_back(&mut out, off, len)?;
            }
        }
    }
    if out.len() == expected {
        Some(out)
    } else {
        None
    }
}

fn copy_back(out: &mut Vec<u8>, offset: usize, len: usize) -> Option<()> {
    if offset == 0 || offset > out.len() {
        return None;
    }
    for _ in 0..len {
        let b = out[out.len() - offset];
        out.push(b);
    }
    Some(())
}

fn read_block(file: &mut File, offset: u64, size: u64) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut data = vec![0u8; size as usize];
    file.read_exact(&mut data).ok()?;
    let mut trailer = [0u8; 5];
    file.read_exact(&mut trailer).ok()?;
    match trailer[0] {
        0 => Some(data),
        1 => snappy_decompress(&data),
        _ => None,
    }
}

fn parse_block(block: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    if block.len() < 4 {
        return Vec::new();
    }
    let restarts = u32::from_le_bytes(block[block.len() - 4..].try_into().unwrap()) as usize;
    let Some(end) = block.len().checked_sub(4 + restarts * 4) else {
        return Vec::new();
    };
    let mut pos = 0usize;
    let mut prev = Vec::new();
    let mut out = Vec::new();
    while pos < end {
        let (Some(shared), Some(non_shared), Some(value_len)) = (
            read_varint(block, &mut pos),
            read_varint(block, &mut pos),
            read_varint(block, &mut pos),
        ) else {
            break;
        };
        let (shared, non_shared, value_len) = (shared as usize, non_shared as usize, value_len as usize);
        if pos + non_shared + value_len > block.len() || shared > prev.len() {
            break;
        }
        let mut key = prev[..shared].to_vec();
        key.extend_from_slice(&block[pos..pos + non_shared]);
        pos += non_shared;
        let value = block[pos..pos + value_len].to_vec();
        pos += value_len;
        prev = key.clone();
        out.push((key, value));
    }
    out
}

fn read_table(path: &Path) -> Result<Vec<(u64, Vec<u8>, Vec<u8>)>, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len < 48 {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(len - 48)).map_err(|e| e.to_string())?;
    let mut footer = [0u8; 48];
    file.read_exact(&mut footer).map_err(|e| e.to_string())?;
    let magic = u64::from_le_bytes(footer[40..48].try_into().unwrap());
    if magic != TABLE_MAGIC {
        return Ok(Vec::new());
    }
    let mut pos = 0usize;
    let _meta_off = read_varint(&footer, &mut pos);
    let _meta_size = read_varint(&footer, &mut pos);
    let Some(idx_off) = read_varint(&footer, &mut pos) else { return Ok(Vec::new()) };
    let Some(idx_size) = read_varint(&footer, &mut pos) else { return Ok(Vec::new()) };
    let Some(idx_block) = read_block(&mut file, idx_off, idx_size) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for (_k, handle) in parse_block(&idx_block) {
        let mut p = 0usize;
        let (Some(off), Some(size)) = (read_varint(&handle, &mut p), read_varint(&handle, &mut p)) else {
            continue;
        };
        let Some(block) = read_block(&mut file, off, size) else { continue };
        for (key, value) in parse_block(&block) {
            if key.len() < 8 {
                continue;
            }
            let tag = u64::from_le_bytes(key[key.len() - 8..].try_into().unwrap());
            if tag & 0xff != 1 {
                continue;
            }
            out.push((tag >> 8, key[..key.len() - 8].to_vec(), value));
        }
    }
    Ok(out)
}

fn read_log(path: &Path) -> Result<Vec<(u64, Vec<u8>, Vec<u8>)>, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut records = Vec::new();
    let mut current = Vec::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let block_remain = LOG_BLOCK - (offset % LOG_BLOCK);
        if block_remain < 7 {
            offset += block_remain;
            continue;
        }
        if offset + 7 > data.len() {
            break;
        }
        let len = u16::from_le_bytes([data[offset + 4], data[offset + 5]]) as usize;
        let rtype = data[offset + 6];
        offset += 7;
        if offset + len > data.len() {
            break;
        }
        let payload = &data[offset..offset + len];
        offset += len;
        match rtype {
            1 => {
                if let Some(entries) = parse_write_batch(payload) {
                    records.extend(entries);
                }
                current.clear();
            }
            2 => {
                current.clear();
                current.extend_from_slice(payload);
            }
            3 => current.extend_from_slice(payload),
            4 => {
                current.extend_from_slice(payload);
                if let Some(entries) = parse_write_batch(&current) {
                    records.extend(entries);
                }
                current.clear();
            }
            _ => {}
        }
    }
    Ok(records)
}

fn parse_write_batch(data: &[u8]) -> Option<Vec<(u64, Vec<u8>, Vec<u8>)>> {
    if data.len() < 12 {
        return None;
    }
    let mut seq = u64::from_le_bytes(data[0..8].try_into().ok()?);
    let _count = u32::from_le_bytes(data[8..12].try_into().ok()?);
    let mut pos = 12usize;
    let mut out = Vec::new();
    while pos < data.len() {
        let kind = data[pos];
        pos += 1;
        let key_len = read_varint(data, &mut pos)? as usize;
        if pos + key_len > data.len() {
            return None;
        }
        let key = data[pos..pos + key_len].to_vec();
        pos += key_len;
        match kind {
            1 => {
                let val_len = read_varint(data, &mut pos)? as usize;
                if pos + val_len > data.len() {
                    return None;
                }
                let value = data[pos..pos + val_len].to_vec();
                pos += val_len;
                out.push((seq, key, value));
            }
            0 => {}
            _ => return None,
        }
        seq += 1;
    }
    Some(out)
}

fn decode_local_storage_value(bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Ok(String::new());
    }
    let body = &bytes[1..];
    match bytes[0] {
        0 => {
            if body.len() % 2 != 0 {
                return Err("UTF-16 长度无效".to_string());
            }
            let units: Vec<u16> = body
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16(&units).map_err(|e| format!("UTF-16 解码失败：{e}"))
        }
        _ => Ok(String::from_utf8_lossy(body).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snappy_decompresses_literals_and_copies() {
        // literal "abc" + copy offset 3 len 4 -> "abcabca"
        let data = [7u8, 0x08, b'a', b'b', b'c', 0x01, 0x03];
        assert_eq!(snappy_decompress(&data).unwrap(), b"abcabca");
    }

    #[test]
    fn decodes_utf16_local_storage_value() {
        let mut bytes = vec![0u8];
        for u in "{\"a\":1}".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_local_storage_value(&bytes).unwrap(), "{\"a\":1}");
    }
}
