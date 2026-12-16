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
}
