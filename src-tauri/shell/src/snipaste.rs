use anyhow::Result;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Mutex;
use once_cell::sync::Lazy;
use screenshots::Screen;
use chrono::Local;
use base64::Engine;

/// 会话帧：BGRA 排列、行紧密排版。
/// Windows 的 DXGI 抓屏原生就是 BGRA，JPEG 编码器可直接消费，
/// 因此抓屏路径上完全没有逐像素通道交换（4K 一次要 20–30ms，正好吃掉 DXGI 的收益）。
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// BGRA 像素，长度 = width * height * 4
    pub data: Vec<u8>,
}

impl Frame {
    pub fn from_bgra(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        if data.len() == (width as usize) * (height as usize) * 4 {
            Some(Self { width, height, data })
        } else {
            None
        }
    }

    /// 转成 image 的 RgbaImage（PNG 编码用；有损路径不需要）
    fn to_rgba(&self) -> screenshots::image::RgbaImage {
        let mut data = self.data.clone();
        let (pixels, _) = data.as_chunks_mut::<4>();
        for px in pixels {
            px.swap(0, 2);
        }
        screenshots::image::RgbaImage::from_raw(self.width, self.height, data)
            .expect("图像尺寸与数据长度不符")
    }
}

/// RGBA（screenshots crate / 其他平台）→ Frame
fn frame_from_rgba(rgba: screenshots::image::RgbaImage) -> Frame {
    let (w, h) = rgba.dimensions();
    let mut data = rgba.into_raw();
    let (pixels, _) = data.as_chunks_mut::<4>();
    for px in pixels {
        px.swap(0, 2);
    }
    Frame { width: w, height: h, data }
}

/// 当前会话抓屏后端：Windows 上优先 DXGI（单帧 ~15ms），不可用时回退 GDI（~200ms/4K）
#[cfg(windows)]
static DUPLICATORS: Lazy<Mutex<Vec<Option<crate::dxgi_capture::Duplicator>>>> =
    Lazy::new(|| Mutex::new(Vec::new()));

static LAST_SCREENSHOT: Lazy<Mutex<Option<String>>> = Lazy::new(|| Mutex::new(None));

/// 贴图窗口数据表：id -> 数据（base64 图像 + 初始几何），供 pin 窗口启动后取回
#[derive(Clone, serde::Serialize)]
pub struct PinData {
    pub image_data: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub visible: bool,
}

static PIN_IMAGES: Lazy<Mutex<std::collections::HashMap<String, PinData>>> =
    Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

static PIN_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn next_pin_id() -> u64 {
    PIN_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub fn insert_pin(id: &str, data: PinData) {
    PIN_IMAGES.lock().unwrap().insert(id.to_string(), data);
}

pub fn get_pin(id: &str) -> Option<PinData> {
    PIN_IMAGES.lock().unwrap().get(id).cloned()
}

pub fn set_pin_visible(id: &str, visible: bool) -> Option<PinData> {
    let mut map = PIN_IMAGES.lock().unwrap();
    if let Some(p) = map.get_mut(id) {
        p.visible = visible;
        Some(p.clone())
    } else {
        None
    }
}

/// 拖动后同步位置到状态表（hide/show 周期后恢复原位用）
pub fn update_pin_position(id: &str, x: i32, y: i32) {
    let mut map = PIN_IMAGES.lock().unwrap();
    if let Some(p) = map.get_mut(id) {
        p.x = x as f64;
        p.y = y as f64;
    }
}

pub fn list_pins() -> Vec<(String, PinData)> {
    PIN_IMAGES
        .lock()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub fn remove_pin(id: &str) -> Option<PinData> {
    PIN_IMAGES.lock().unwrap().remove(id)
}

/// 会话中的每块显示器：几何 + 该屏定格 PNG 的临时路径（多屏会话每屏一条）
#[derive(Clone, serde::Serialize)]
pub struct SessionMonitor {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub path: String,
}

static SESSION_MONITORS: Lazy<Mutex<Vec<SessionMonitor>>> =
    Lazy::new(|| Mutex::new(Vec::new()));

pub fn set_session_monitors(monitors: Vec<SessionMonitor>) {
    *SESSION_MONITORS.lock().unwrap() = monitors;
}

pub fn get_session_monitors() -> Vec<SessionMonitor> {
    SESSION_MONITORS.lock().unwrap().clone()
}

/// 后台编码完成后回填某屏的 PNG 落盘路径（历史回放用）
pub fn set_session_monitor_path(index: usize, path: String) {
    if let Some(m) = SESSION_MONITORS.lock().unwrap().get_mut(index) {
        m.path = path;
    }
}

/// 会话原始帧（与 SESSION_MONITORS 同索引）。裁剪直接读它：
/// 用户框选可能在 PNG 落盘之前完成，等文件就会引入几百毫秒到数秒的延迟。
/// 会话原始帧条目（Arc 便于后台编码与裁剪共享同一块像素）
type FrameSlot = Option<std::sync::Arc<Frame>>;

static SESSION_FRAMES: Lazy<Mutex<Vec<FrameSlot>>> = Lazy::new(|| Mutex::new(Vec::new()));

pub fn set_session_frames(frames: Vec<Frame>) {
    *SESSION_FRAMES.lock().unwrap() = frames
        .into_iter()
        .map(|f| Some(std::sync::Arc::new(f)))
        .collect();
}

/// 取某屏的原始帧（克隆 Arc，锁即刻释放）
pub fn session_frame(index: usize) -> Option<std::sync::Arc<Frame>> {
    SESSION_FRAMES
        .lock()
        .unwrap()
        .get(index)
        .and_then(|f| f.clone())
}

/// overlay 显示用的每屏 JPEG base64（后台编码完成后填充）
static DISPLAY_IMAGES: Lazy<Mutex<Vec<Option<String>>>> = Lazy::new(|| Mutex::new(Vec::new()));

pub fn set_display_image(index: usize, base64: String) {
    let mut images = DISPLAY_IMAGES.lock().unwrap();
    if images.len() <= index {
        images.resize(index + 1, None);
    }
    images[index] = Some(base64);
}

pub fn display_image(index: usize) -> Option<String> {
    DISPLAY_IMAGES
        .lock()
        .unwrap()
        .get(index)
        .and_then(|s| s.clone())
}

/// 显示用 JPEG（有损，但体积比 PNG 小一个数量级：4K 约 0.6–1 MB vs 8–15 MB）。
/// overlay 只是背景，画质损失不可见；OCR 仍走无损帧。
/// 用 jpeg-encoder（SIMD）而不是 image 自带的编码器：4K 单帧 240ms → 约 90ms。
pub fn encode_display_jpeg(frame: &Frame) -> Result<String> {
    use jpeg_encoder::{ColorType, Encoder};
    let mut buf = Vec::new();
    Encoder::new(&mut buf, 85)
        .encode(&frame.data, frame.width as u16, frame.height as u16, ColorType::Bgra)
        .map_err(|e| anyhow::anyhow!("JPEG 编码失败: {e}"))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(&buf))
}

/// 无损 PNG（OCR、历史与长截图最终导出共用），编码较慢，放后台跑
pub fn encode_png(frame: &Frame) -> Result<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    frame
        .to_rgba()
        .write_to(&mut buf, screenshots::image::ImageOutputFormat::Png)?;
    Ok(buf.into_inner())
}

/// 跨屏裁剪输出：临时文件路径 + base64（保存/复制/贴图直接用字节）
#[derive(serde::Serialize)]
pub struct CropOutput {
    pub path: String,
    pub base64: String,
}

/// 显示器几何（不抓屏）。以 Tauri/tao 的 Monitor 为准：它返回的 position/size
/// 明确是物理像素。screenshots crate 的 display_info 在 macOS 上是逻辑尺寸
/// （Retina 上只有物理的一半），拿它去 set_size(Physical) 会让覆盖层只有半屏大。
#[derive(Clone, serde::Serialize)]
pub struct MonitorInfo {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

/// 诊断：screenshots/display_info 侧报的几何（x, y, w, h, scale）。
/// 和 tao 的 Monitor 对照一次就能确认「谁给的是物理像素」，别再靠猜。
pub fn screen_infos() -> Vec<(i32, i32, u32, u32, f32)> {
    Screen::all()
        .map(|screens| {
            screens
                .iter()
                .map(|s| {
                    let d = &s.display_info;
                    (d.x, d.y, d.width, d.height, d.scale_factor)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 枚举全部显示器的物理几何（不抓屏）。Windows 以 DXGI 输出几何为准，
/// 其他平台用 screenshots/display-info；macOS 的 display_info 是逻辑点，乘 scale 转物理像素。
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>> {
    #[cfg(windows)]
    {
        let outputs = crate::dxgi_capture::enumerate_outputs();
        if !outputs.is_empty() {
            return Ok(outputs
                .into_iter()
                .map(|o| {
                    let scale = monitor_scale_at(
                        o.x + o.width as i32 / 2,
                        o.y + o.height as i32 / 2,
                    );
                    MonitorInfo {
                        x: o.x,
                        y: o.y,
                        width: o.width,
                        height: o.height,
                        scale,
                    }
                })
                .collect());
        }
    }
    let screens = Screen::all().map_err(|e| anyhow::anyhow!("枚举显示器失败: {e}"))?;
    if screens.is_empty() {
        return Err(anyhow::anyhow!("找不到可用屏幕"));
    }
    Ok(screens
        .iter()
        .map(|s| {
            let d = &s.display_info;
            let scale = d.scale_factor as f64;
            #[cfg(target_os = "macos")]
            let (x, y, width, height) = (
                (d.x as f64 * scale).round() as i32,
                (d.y as f64 * scale).round() as i32,
                (d.width as f64 * scale).round() as u32,
                (d.height as f64 * scale).round() as u32,
            );
            #[cfg(not(target_os = "macos"))]
            let (x, y, width, height) = (d.x, d.y, d.width, d.height);
            MonitorInfo { x, y, width, height, scale }
        })
        .collect())
}

#[cfg(windows)]
fn monitor_scale_at(x: i32, y: i32) -> f64 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let hmon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    let mut dx = 96u32;
    let mut dy = 96u32;
    let ok = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok();
    if ok && dx > 0 {
        dx as f64 / 96.0
    } else {
        1.0
    }
}

/// 把 screenshots 的 Screen 与物理几何对应起来。
/// display_info 的宽高单位跨平台不一致（Windows 是物理像素，mac 是逻辑点），
/// 所以两种口径都试：直接比，或乘上 scale 后比。
fn find_screen<'a>(
    screens: &'a [screenshots::Screen],
    info: &MonitorInfo,
) -> Option<&'a screenshots::Screen> {
    screens.iter().find(|s| {
        let d = &s.display_info;
        let phys_w = (d.width as f64 * d.scale_factor as f64).round() as i64;
        let phys_h = (d.height as f64 * d.scale_factor as f64).round() as i64;
        (d.width as i64 == info.width as i64 && d.height as i64 == info.height as i64)
            || (phys_w == info.width as i64 && phys_h == info.height as i64)
    })
}

/// 抓图尺寸与几何不一致时按几何缩放，保证「窗口尺寸 == 图尺寸」
/// （否则 Retina 上会出现半屏窗口里缩着一整张图）
fn fit_frame(frame: Frame, info: &MonitorInfo) -> Frame {
    if frame.width == info.width && frame.height == info.height {
        return frame;
    }
    use screenshots::image::imageops;
    let rgba = frame.to_rgba();
    let resized = imageops::resize(
        &rgba,
        info.width.max(1),
        info.height.max(1),
        imageops::FilterType::Triangle,
    );
    frame_from_rgba(resized)
}

/// 抓全部显示器。
/// 串行而非并行：GDI 抓屏要从显存读回，两个线程同时 BitBlt 会互相抢显存带宽，
/// 实测并行反而比串行慢（315ms vs ~200ms），所以这里老老实实一块一块来。
pub fn capture_all_monitors() -> Result<Vec<Frame>> {
    #[cfg(windows)]
    if let Some(frames) = capture_via_dxgi() {
        return Ok(frames);
    }
    // 回退：GDI 逐屏抓（4K 一帧约 200ms，只在 DXGI 不可用时走到）
    let infos = enumerate_monitors()?;
    let screens = Screen::all()?;
    let mut frames = Vec::with_capacity(infos.len());
    for info in &infos {
        let screen = find_screen(&screens, info)
            .ok_or_else(|| anyhow::anyhow!("显示器列表与系统几何不一致"))?;
        frames.push(fit_frame(frame_from_rgba(screen.capture()?), info));
    }
    Ok(frames)
}

/// 用 DXGI Desktop Duplication 抓全部屏；任何一块屏不匹配/失败都整体回退到 GDI。
#[cfg(windows)]
fn capture_via_dxgi() -> Option<Vec<Frame>> {
    let geometry = enumerate_monitors().ok()?;
    let need_prepare = DUPLICATORS
        .lock()
        .ok()
        .map(|g| g.len() != geometry.len())
        .unwrap_or(true);
    if need_prepare {
        let _ = prepare_capture_backend();
    }
    let mut guards = DUPLICATORS.lock().ok()?;
    if guards.len() != geometry.len() {
        return None;
    }
    let mut frames = Vec::with_capacity(geometry.len());
    for (i, geo) in geometry.iter().enumerate() {
        let Some(slot) = guards.get_mut(i) else {
            return None;
        };
        let Some(dup) = slot.as_mut() else {
            return None;
        };
        // 显示器位置/尺寸变了（热插拔、改分辨率）→ 复制器过期，整体回退
        if dup.origin != (geo.x, geo.y) || dup.size() != (geo.width, geo.height) {
            *slot = None;
            return None;
        }
        let data = match dup.capture_bgra() {
            Ok(data) => data,
            Err(_) => {
                // 复制器可能因 UAC/锁屏/切分辨率失效，清空槽位回退 GDI
                *slot = None;
                return None;
            }
        };
        let (w, h) = dup.size();
        frames.push(Frame::from_bgra(w, h, data)?);
    }
    Some(frames)
}

/// 抓取指定单块显示器（供长截图高频轮询使用：只抓目标屏，避免多屏拖慢节奏）。
/// Windows 优先复用已预热的 DXGI 复制器（~15ms），失效或未匹配时回退 GDI。
pub fn capture_monitor(info: &MonitorInfo) -> Result<Frame> {
    #[cfg(windows)]
    {
        let need_prepare = DUPLICATORS
            .lock()
            .ok()
            .map(|g| g.is_empty())
            .unwrap_or(true);
        if need_prepare {
            let _ = prepare_capture_backend();
        }
        if let Some(frame) = capture_single_via_dxgi(info) {
            return Ok(frame);
        }
    }
    let screens = Screen::all()?;
    let screen = find_screen(&screens, info)
        .ok_or_else(|| anyhow::anyhow!("找不到对应显示器 ({},{})", info.x, info.y))?;
    Ok(fit_frame(frame_from_rgba(screen.capture()?), info))
}

#[cfg(windows)]
fn capture_single_via_dxgi(info: &MonitorInfo) -> Option<Frame> {
    let mut guards = DUPLICATORS.lock().ok()?;
    for slot in guards.iter_mut() {
        let matched = slot
            .as_ref()
            .map(|d| d.origin == (info.x, info.y) && d.size() == (info.width, info.height))
            .unwrap_or(false);
        if !matched {
            continue;
        }
        let dup = slot.as_mut()?;
        match dup.capture_bgra() {
            Ok(data) => {
                let (w, h) = dup.size();
                return Frame::from_bgra(w, h, data);
            }
            Err(_) => {
                // 复制器可能因 UAC/切分辨率失效，清空槽位回退 GDI
                *slot = None;
                return None;
            }
        }
    }
    None
}

/// 预热抓屏后端：为每块屏建立 DXGI 复制器（初始化 ~30–250ms/屏）。
/// 放在启动后的预热任务里做，避免把初始化成本算到按键路径上。
#[cfg(windows)]
pub fn prepare_capture_backend() -> Result<()> {
    let geometry = enumerate_monitors()?;
    let outputs = crate::dxgi_capture::enumerate_outputs();
    let mut duplicators = Vec::with_capacity(geometry.len());
    for geo in &geometry {
        let matched = outputs.iter().find(|o| {
            o.x == geo.x && o.y == geo.y && o.width == geo.width && o.height == geo.height
        });
        duplicators.push(match matched {
            Some(info) => crate::dxgi_capture::Duplicator::new(info.adapter_index, info.output_index).ok(),
            None => None,
        });
    }
    let usable = duplicators.iter().filter(|d| d.is_some()).count();
    eprintln!("[capture] DXGI 预热：{usable}/{} 块屏", duplicators.len());
    *DUPLICATORS.lock().unwrap() = duplicators;
    Ok(())
}

#[cfg(not(windows))]
pub fn prepare_capture_backend() -> Result<()> {
    Ok(())
}

// ============ 跨屏选区会话 ============

/// 跨屏选区的共享状态：所有 overlay 窗口把全局物理坐标上报到 Rust，
/// 由 Rust 广播给每个窗口渲染。覆盖层铺满全部屏幕，拖拽期间的 move/up
/// 必然落在某个窗口上，因此不需要全局鼠标钩子。
#[derive(Clone, Default, serde::Serialize)]
pub struct SelectionState {
    pub dragging: bool,
    pub start: Option<(f64, f64)>,
    pub current: (f64, f64),
}

impl SelectionState {
    /// 归一化后的全局物理矩形 (x, y, w, h)；未开始拖拽时为 None
    pub fn rect(&self) -> Option<(f64, f64, f64, f64)> {
        let (sx, sy) = self.start?;
        let (cx, cy) = self.current;
        Some((
            sx.min(cx),
            sy.min(cy),
            (sx - cx).abs(),
            (sy - cy).abs(),
        ))
    }
}

static SELECTION: Lazy<Mutex<SelectionState>> = Lazy::new(|| Mutex::new(SelectionState::default()));

/// 当前会话是否为「松开即识别」模式（instant）
static SESSION_INSTANT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 最后一次用户活动时刻（空闲超时用）
static LAST_ACTIVITY: Lazy<Mutex<std::time::Instant>> =
    Lazy::new(|| Mutex::new(std::time::Instant::now()));

pub fn set_session_instant(instant: bool) {
    SESSION_INSTANT.store(instant, std::sync::atomic::Ordering::SeqCst);
}

pub fn is_session_instant() -> bool {
    SESSION_INSTANT.load(std::sync::atomic::Ordering::SeqCst)
}

pub fn touch_activity() {
    *LAST_ACTIVITY.lock().unwrap() = std::time::Instant::now();
}

pub fn activity_elapsed_secs() -> u64 {
    LAST_ACTIVITY.lock().unwrap().elapsed().as_secs()
}

pub fn selection_down(x: f64, y: f64) {
    *SELECTION.lock().unwrap() = SelectionState {
        dragging: true,
        start: Some((x, y)),
        current: (x, y),
    };
}

pub fn selection_move(x: f64, y: f64) {
    let mut s = SELECTION.lock().unwrap();
    if s.dragging {
        s.current = (x, y);
    }
}

pub fn selection_up() {
    SELECTION.lock().unwrap().dragging = false;
}

/// 清空选区（历史切换/贴图后继续框选等场景）
pub fn selection_clear() {
    *SELECTION.lock().unwrap() = SelectionState::default();
}

/// 单击吸附窗口：直接采纳完整矩形
pub fn selection_set_rect(x: f64, y: f64, w: f64, h: f64) {
    *SELECTION.lock().unwrap() = SelectionState {
        dragging: false,
        start: Some((x, y)),
        current: (x + w, y + h),
    };
}

pub fn selection_snapshot() -> SelectionState {
    SELECTION.lock().unwrap().clone()
}

/// 清空会话状态（显示器列表、选区、原始帧、显示图、instant 标记）
pub fn clear_session() {
    SESSION_MONITORS.lock().unwrap().clear();
    SESSION_FRAMES.lock().unwrap().clear();
    DISPLAY_IMAGES.lock().unwrap().clear();
    *SELECTION.lock().unwrap() = SelectionState::default();
    SESSION_INSTANT.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// 会话是否还在进行（显示器列表非空）。
/// overlay 窗口被外部关闭（Alt+F4）时用它区分「正常收尾中」和「会话仍活着」。
pub fn session_active() -> bool {
    !SESSION_MONITORS.lock().unwrap().is_empty()
}

/// 从会话原始帧中裁剪全局物理矩形（可跨屏）。
/// 各屏帧本就处于同一全局物理坐标系（screens crate 按物理像素逐屏捕获，
/// 显示器在虚拟桌面平铺），把每块屏的交集部分按「交集原点 − 选区原点」原样
/// 摆放即可 1:1 无缝重建选区内容，输出尺寸 = 选区全局物理尺寸。
/// 不做跨屏密度归一：密度差异是屏幕的真实像素密度，重采样反而引入失真。
pub fn crop_session_frame(rect: (f64, f64, f64, f64)) -> Result<Frame> {
    let (rx, ry, rw, rh) = rect;
    if rw < 1.0 || rh < 1.0 {
        anyhow::bail!("选区太小");
    }
    let (rx, ry) = (rx.round() as i32, ry.round() as i32);
    let (rw, rh) = (rw.round().max(1.0) as u32, rh.round().max(1.0) as u32);

    let monitors = get_session_monitors();
    let mut canvas = Frame {
        width: rw,
        height: rh,
        data: vec![0u8; (rw as usize) * (rh as usize) * 4],
    };
    let mut painted = false;
    for (i, m) in monitors.iter().enumerate() {
        let ix = rx.max(m.x);
        let iy = ry.max(m.y);
        let ix2 = (rx + rw as i32).min(m.x + m.width as i32);
        let iy2 = (ry + rh as i32).min(m.y + m.height as i32);
        if ix2 <= ix || iy2 <= iy {
            continue;
        }
        let Some(frame) = session_frame(i) else { continue };
        let row_bytes = (ix2 - ix) as usize * 4;
        for row in iy..iy2 {
            let src = (((row - m.y) as usize) * (frame.width as usize) + (ix - m.x) as usize) * 4;
            let dst = (((row - ry) as usize) * (rw as usize) + (ix - rx) as usize) * 4;
            canvas.data[dst..dst + row_bytes].copy_from_slice(&frame.data[src..src + row_bytes]);
        }
        painted = true;
    }
    if !painted {
        anyhow::bail!("选区不在任何屏幕内");
    }
    Ok(canvas)
}

pub fn crop_session_region(rect: (f64, f64, f64, f64)) -> Result<Vec<u8>> {
    let canvas = crop_session_frame(rect)?;
    encode_png(&canvas)
}

/// 截图历史环形缓冲（最近 10 张），供 overlay 历史回放
static HISTORY: Lazy<Mutex<std::collections::VecDeque<String>>> =
    Lazy::new(|| Mutex::new(std::collections::VecDeque::new()));
static HISTORY_INDEX: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(-1);

pub fn push_history(path: String) {
    let mut q = HISTORY.lock().unwrap();
    if q.back().map(|b| b == &path).unwrap_or(false) {
        HISTORY_INDEX.store(q.len() as isize - 1, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    q.push_back(path);
    while q.len() > 10 {
        q.pop_front();
    }
    HISTORY_INDEX.store(q.len() as isize - 1, std::sync::atomic::Ordering::Relaxed);
}

/// 在历史中前后移动 delta 步，返回该帧路径
pub fn history_step(delta: isize) -> Option<String> {
    let q = HISTORY.lock().unwrap();
    if q.is_empty() {
        return None;
    }
    let len = q.len() as isize;
    let cur = HISTORY_INDEX.load(std::sync::atomic::Ordering::Relaxed);
    let next = (cur + delta).clamp(0, len - 1);
    HISTORY_INDEX.store(next, std::sync::atomic::Ordering::Relaxed);
    q.get(next as usize).cloned()
}

/// 窗口检测结果（物理坐标矩形）
#[derive(Clone, serde::Serialize)]
pub struct DetectRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 检测物理坐标点下的可见窗口（DWM 扩展边界，窗口级）
#[cfg(windows)]
pub fn detect_window_at(cx: i32, cy: i32) -> anyhow::Result<Option<DetectRect>> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindowVisible, GWL_EXSTYLE,
        WS_EX_TOOLWINDOW,
    };

    struct Ctx {
        cx: i32,
        cy: i32,
        self_pid: u32,
        result: Option<DetectRect>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if ex_style & (WS_EX_TOOLWINDOW.0 as isize) != 0 {
                return BOOL(1);
            }
            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == ctx.self_pid {
                return BOOL(1);
            }
            // cloaked（UWP 挂起等不可见窗口）跳过
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return BOOL(1);
            }
            let mut rect = RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut rect as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_err()
            {
                return BOOL(1);
            }
            // Z 序首个包含光标的窗口即最上层可见窗口
            if ctx.result.is_none()
                && ctx.cx >= rect.left
                && ctx.cx < rect.right
                && ctx.cy >= rect.top
                && ctx.cy < rect.bottom
            {
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                if w > 0 && h > 0 {
                    ctx.result = Some(DetectRect { x: rect.left, y: rect.top, width: w, height: h });
                }
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        cx,
        cy,
        self_pid: std::process::id(),
        result: None,
    };
    unsafe {
        EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Ctx as isize))
            .map_err(|e| anyhow::anyhow!("EnumWindows failed: {e}"))?;
    }
    Ok(ctx.result)
}

#[cfg(not(windows))]
pub fn detect_window_at(_cx: i32, _cy: i32) -> anyhow::Result<Option<DetectRect>> {
    Ok(None)
}

pub struct SnipasteManager;

/// 应用受管的临时目录：截图/裁剪/贴图/日志全部收拢于此，
/// clear_temp_cache 一次清空。
pub fn managed_temp_dir() -> PathBuf {
    std::env::temp_dir().join("moment_ocr")
}

impl SnipasteManager {
    /// 从全屏截图中裁剪区域
    pub fn crop_region(data: &[u8], x: u32, y: u32, width: u32, height: u32) -> Result<Vec<u8>> {
        use screenshots::image::io::Reader;
        let img = Reader::new(Cursor::new(data)).with_guessed_format()?.decode()?;
        let cropped = img.crop_imm(x, y, width, height);
        let mut buf = Cursor::new(Vec::new());
        cropped.write_to(&mut buf, screenshots::image::ImageOutputFormat::Png)?;
        Ok(buf.into_inner())
    }

    /// 保存到文件
    pub fn save_to_file(data: &[u8], path: &PathBuf) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, data)?;
        Ok(())
    }

    /// 生成临时文件路径
    pub fn generate_temp_path(prefix: &str) -> PathBuf {
        let timestamp = Local::now().format("%Y%m%d_%H%M%S%3f");
        managed_temp_dir().join(format!("{}_{}.png", prefix, timestamp))
    }

    /// 保存截图路径
    pub fn set_last_screenshot(path: String) {
        *LAST_SCREENSHOT.lock().unwrap() = Some(path);
    }

    /// 获取截图路径
    pub fn get_last_screenshot() -> Option<String> {
        LAST_SCREENSHOT.lock().unwrap().clone()
    }

    /// 图片转 base64
    pub fn image_to_base64(path: &str) -> Result<String> {
        let data = std::fs::read(path)?;
        Ok(base64::engine::general_purpose::STANDARD.encode(&data))
    }
}

impl Default for SnipasteManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SnipasteManager {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_ring_keeps_last_10_and_steps_within_bounds() {
        for i in 0..12 {
            push_history(format!("/tmp/frame-{i}.png"));
        }
        // 只保留最近 10 张
        let last = history_step(0).unwrap();
        assert_eq!(last, "/tmp/frame-11.png");
        // 连续向前 9 步都在界内，不会越界到更早被挤出的帧
        let mut cur = last;
        for i in (2..11).rev() {
            cur = history_step(-1).unwrap();
            assert_eq!(cur, format!("/tmp/frame-{i}.png"));
        }
        // 到头后继续向前停在第一帧
        assert_eq!(history_step(-1).unwrap(), cur);
        // 重复 push 同一帧不产生重复项
        push_history(cur.clone());
        assert_eq!(history_step(0).unwrap(), cur);
    }
}
