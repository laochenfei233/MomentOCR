//! 垂直滚动长截图拼接引擎（纯像素算法，无 UI/平台依赖）。
//!
//! 输入为紧密排列的 BGRA 帧（与 DXGI 抓屏和 `snipaste::Frame` 一致），画布直接按行追加，
//! 避免旧实现每帧全量拷贝的重分配开销。匹配过程依次处理：
//! 1. 水平边距裁切（避让右侧滚动条变化）；
//! 2. 静止帧过滤；
//! 3. 非纯色固定顶栏 / 固定底栏检测（避免固定导航栏干扰匹配，也避免固定底栏重复拼入）；
//! 4. 16 桶行特征粗搜 + 2D 像素级全重叠精搜（含纹理区专项校验，防止纯白页面误对齐）。

use anyhow::{anyhow, ensure, Result};
use base64::Engine;

use crate::snipaste::Frame;

/// 拼接画布高度上限（物理像素，约 18–20 屏 1080p，兼顾长网页与内存安全）
pub const MAX_STITCH_HEIGHT: u32 = 20_000;

/// 粗搜行特征的分桶数量（把水平采样区均分为 16 桶求 RGB 均值）
const PROFILE_BINS: usize = 16;

/// 单次拼接尝试的结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StitchOutcome {
    /// 与上一基准帧几乎无变化（页面未滚动或已到底部）
    Unchanged,
    /// 成功找到重叠并追加了 `added_rows` 行新内容
    Stitched { added_rows: u32, total_height: u32 },
    /// 找不到可信重叠（通常因为单次滚幅超过一屏或反向滚动）
    NoOverlap,
    /// 已达到最大拼接高度上限
    MaxHeightReached { total_height: u32 },
}

/// 垂直滚动拼接器
pub struct ScrollStitcher {
    width: u32,
    frame_height: u32,
    /// 已拼接画布（紧密排列 BGRA，长度 = width * canvas_height * 4）
    canvas: Vec<u8>,
    canvas_height: u32,
    /// 上一次成功参与拼接的原始单帧（用于与下一帧比较静态栏与重叠位移）
    prev_frame: Frame,
    /// 画布末尾当前保留的固定底栏行数（下次拼接新帧前需先回退覆盖）
    active_footer_rows: u32,
    /// 已拼入的有效帧数（含首帧）
    frame_count: u32,
    /// 单实例允许的最大高度（生产用 MAX_STITCH_HEIGHT，测试可调小验证上限逻辑）
    max_height: u32,
}

/// 单行粗特征：16 桶平均 BGR + 行内水平梯度均值
#[derive(Clone)]
struct RowProfile {
    bins: [[u8; 3]; PROFILE_BINS],
    /// 行内相邻采样像素的平均通道差，用于区分「有内容的行」和「纯色空白行」
    energy: f32,
}

impl ScrollStitcher {
    /// 以首帧初始化拼接器
    pub fn new(first_frame: Frame) -> Result<Self> {
        Self::with_max_height(first_frame, MAX_STITCH_HEIGHT)
    }

    /// 以指定高度上限初始化（主要供单元测试覆盖上限边界）
    pub fn with_max_height(first_frame: Frame, max_height: u32) -> Result<Self> {
        ensure!(
            first_frame.width > 0 && first_frame.height > 0,
            "首帧尺寸无效：{}x{}",
            first_frame.width,
            first_frame.height
        );
        let expected_len = (first_frame.width as usize)
            .checked_mul(first_frame.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| anyhow!("首帧尺寸溢出"))?;
        ensure!(
            first_frame.data.len() == expected_len,
            "首帧字节长度与尺寸不符：got {}, want {}",
            first_frame.data.len(),
            expected_len
        );
        ensure!(max_height >= first_frame.height, "高度上限不能小于首帧高度");

        let width = first_frame.width;
        let frame_height = first_frame.height;
        let canvas = first_frame.data.clone();
        Ok(Self {
            width,
            frame_height,
            canvas,
            canvas_height: frame_height,
            prev_frame: first_frame,
            active_footer_rows: 0,
            frame_count: 1,
            max_height,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.canvas_height
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    /// 推入一帧新截图，返回拼接结果
    pub fn push_frame(&mut self, curr: Frame) -> Result<StitchOutcome> {
        ensure!(
            curr.width == self.width && curr.height == self.frame_height,
            "新帧尺寸 {}x{} 与首帧 {}x{} 不一致",
            curr.width,
            curr.height,
            self.width,
            self.frame_height
        );
        ensure!(
            curr.data.len() == (self.width as usize) * (self.frame_height as usize) * 4,
            "新帧像素数据长度不符"
        );

        if self.canvas_height >= self.max_height {
            return Ok(StitchOutcome::MaxHeightReached {
                total_height: self.canvas_height,
            });
        }

        let (x_start, x_end) = horizontal_roi(self.width);

        // 1) 静止帧过滤：主内容区几乎无变化时直接跳过
        if is_frame_unchanged(&self.prev_frame, &curr, x_start, x_end) {
            return Ok(StitchOutcome::Unchanged);
        }

        // 2) 检测相邻两帧的固定顶栏与固定底栏（忽略纯色留白）
        let (mut top_static, mut bottom_static) =
            detect_static_chrome(&self.prev_frame, &curr, x_start, x_end);

        // 确保有效内容区高度足够匹配；否则放弃固定栏扣除，整帧参与匹配
        if self.frame_height.saturating_sub(top_static + bottom_static) < 48 {
            top_static = 0;
            bottom_static = 0;
        }

        let content_top = top_static;
        let content_bottom = self.frame_height - bottom_static;

        // 3) 粗精两阶段搜索向下滚动位移 dy > 0
        let Some(dy) = find_scroll_offset(
            &self.prev_frame,
            &curr,
            x_start,
            x_end,
            content_top,
            content_bottom,
        ) else {
            return Ok(StitchOutcome::NoOverlap);
        };

        // 4) 裁剪并追加到画布（先回退上一帧末尾的固定底栏，再拼入新内容 + 新底栏）
        let remaining_budget = self.max_height.saturating_sub(self.canvas_height);
        if remaining_budget == 0 {
            return Ok(StitchOutcome::MaxHeightReached {
                total_height: self.canvas_height,
            });
        }

        let effective_dy = dy.min(remaining_budget);
        let row_bytes = (self.width as usize) * 4;

        // 回退本次检测到的固定底栏行数（不大于画布已有高度），再拼入新内容 + 新底栏
        let trim_rows = bottom_static.min(self.canvas_height);
        let new_base_rows = self.canvas_height - trim_rows;
        self.canvas.truncate(new_base_rows as usize * row_bytes);

        // 紧接上一帧有效内容末尾（content_bottom），从 curr 的 content_bottom - dy 开始写入
        // 新暴露出的 effective_dy 行内容，以及新帧的固定底栏
        let src_start = content_bottom.saturating_sub(dy) as usize;
        let src_content_end = src_start + effective_dy as usize;
        self.canvas
            .extend_from_slice(&curr.data[src_start * row_bytes..src_content_end * row_bytes]);

        if bottom_static > 0 {
            let footer_start = content_bottom as usize;
            let footer_end = self.frame_height as usize;
            self.canvas
                .extend_from_slice(&curr.data[footer_start * row_bytes..footer_end * row_bytes]);
        }

        self.canvas_height = (self.canvas.len() / row_bytes) as u32;
        self.active_footer_rows = bottom_static;
        self.prev_frame = curr;
        self.frame_count += 1;

        if self.canvas_height >= self.max_height {
            Ok(StitchOutcome::MaxHeightReached {
                total_height: self.canvas_height,
            })
        } else {
            Ok(StitchOutcome::Stitched {
                added_rows: effective_dy,
                total_height: self.canvas_height,
            })
        }
    }

    /// 导出完整拼接结果为 `Frame`（BGRA，供最终 PNG 编码使用）
    pub fn to_frame(&self) -> Frame {
        Frame {
            width: self.width,
            height: self.canvas_height,
            data: self.canvas.clone(),
        }
    }

    /// 编码实时缩略预览图（JPEG base64）。
    ///
    /// 等比缩放到宽度 `<= max_width`；若超长超过 `max_height`，截取底部最新 `max_height` 行，
    /// 让用户在 HUD 预览里始终看清正在拼接的最新位置。
    pub fn encode_preview_jpeg(&self, max_width: u32, max_height: u32) -> Result<String> {
        use jpeg_encoder::{ColorType, Encoder};

        let tw = self.width.min(max_width.max(1)).max(1);
        let scaled_h =
            (((self.canvas_height as u64) * (tw as u64)) / (self.width as u64)).max(1) as u32;
        let th = scaled_h.min(max_height.max(1)).max(1);

        // 若缩后仍超过 max_height，从画布尾部截取对应源行区间
        let (src_y_offset, src_span_h) = if scaled_h > th {
            let need_src_h = (((th as u64) * (self.width as u64)) / (tw as u64))
                .max(1)
                .min(self.canvas_height as u64) as u32;
            (self.canvas_height - need_src_h, need_src_h)
        } else {
            (0, self.canvas_height)
        };

        let mut thumb = vec![0u8; (tw as usize) * (th as usize) * 4];
        let src_row_bytes = (self.width as usize) * 4;

        // 简易区域均值采样（速度快且文字抗锯齿比最近邻清晰得多）
        for ty in 0..th as usize {
            let sy0 = src_y_offset as usize + (ty * src_span_h as usize) / th as usize;
            let sy1 = (src_y_offset as usize + ((ty + 1) * src_span_h as usize) / th as usize)
                .max(sy0 + 1)
                .min(self.canvas_height as usize);

            for tx in 0..tw as usize {
                let sx0 = (tx * self.width as usize) / tw as usize;
                let sx1 = (((tx + 1) * self.width as usize) / tw as usize)
                    .max(sx0 + 1)
                    .min(self.width as usize);

                // 每个目标像素最多在源盒里采 4×4 点，兼顾清晰度与 1ms 级耗时
                let step_y = ((sy1 - sy0) / 4).max(1);
                let step_x = ((sx1 - sx0) / 4).max(1);

                let (mut sb, mut sg, mut sr, mut cnt) = (0u32, 0u32, 0u32, 0u32);
                let mut sy = sy0;
                while sy < sy1 {
                    let row_off = sy * src_row_bytes;
                    let mut sx = sx0;
                    while sx < sx1 {
                        let p = row_off + sx * 4;
                        sb += self.canvas[p] as u32;
                        sg += self.canvas[p + 1] as u32;
                        sr += self.canvas[p + 2] as u32;
                        cnt += 1;
                        sx += step_x;
                    }
                    sy += step_y;
                }
                let dst = (ty * tw as usize + tx) * 4;
                if let Some(b) = sb.checked_div(cnt) {
                    thumb[dst] = b as u8;
                    thumb[dst + 1] = sg.checked_div(cnt).unwrap_or(0) as u8;
                    thumb[dst + 2] = sr.checked_div(cnt).unwrap_or(0) as u8;
                    thumb[dst + 3] = 255;
                }
            }
        }

        let mut buf = Vec::new();
        Encoder::new(&mut buf, 72)
            .encode(&thumb, tw as u16, th as u16, ColorType::Bgra)
            .map_err(|e| anyhow!("预览图 JPEG 编码失败: {e}"))?;
        Ok(base64::engine::general_purpose::STANDARD.encode(&buf))
    }
}

/// 计算匹配用的水平有效区间：宽度足够时避让右侧滚动条（最多 28px）与左侧细边（最多 8px）
fn horizontal_roi(width: u32) -> (u32, u32) {
    if width < 80 {
        return (0, width);
    }
    let left = (width / 32).min(8);
    let right = (width / 12).clamp(16, 28);
    if width.saturating_sub(left + right) >= 32 {
        (left, width - right)
    } else {
        (0, width)
    }
}

/// 判断两帧在水平主内容区内是否几乎完全一致
fn is_frame_unchanged(prev: &Frame, curr: &Frame, x_start: u32, x_end: u32) -> bool {
    let row_bytes = (prev.width as usize) * 4;
    let step_x = ((x_end - x_start) / 160).max(1) as usize;
    let step_y = (prev.height / 160).max(1) as usize;

    let mut diff_sum: u64 = 0;
    let mut changed_px: u64 = 0;
    let mut total_px: u64 = 0;

    let mut y = 0usize;
    while y < prev.height as usize {
        let base = y * row_bytes;
        let mut x = x_start as usize;
        while x < x_end as usize {
            let p = base + x * 4;
            let db = prev.data[p].abs_diff(curr.data[p]) as u64;
            let dg = prev.data[p + 1].abs_diff(curr.data[p + 1]) as u64;
            let dr = prev.data[p + 2].abs_diff(curr.data[p + 2]) as u64;
            diff_sum += db + dg + dr;
            if db.max(dg).max(dr) > 10 {
                changed_px += 1;
            }
            total_px += 1;
            x += step_x;
        }
        y += step_y;
    }

    if total_px == 0 {
        return true;
    }
    let mad = diff_sum as f64 / (total_px * 3) as f64;
    let changed_ratio = changed_px as f64 / total_px as f64;
    changed_ratio < 0.003 && mad < 1.0
}

/// 单行两帧平均绝对通道差
fn row_diff_mad(prev: &Frame, curr: &Frame, y: u32, x_start: u32, x_end: u32) -> f32 {
    let base = (y as usize) * (prev.width as usize) * 4;
    let step = ((x_end - x_start) / 128).max(1) as usize;
    let mut sum: u64 = 0;
    let mut cnt: u64 = 0;
    let mut x = x_start as usize;
    while x < x_end as usize {
        let p = base + x * 4;
        sum += prev.data[p].abs_diff(curr.data[p]) as u64
            + prev.data[p + 1].abs_diff(curr.data[p + 1]) as u64
            + prev.data[p + 2].abs_diff(curr.data[p + 2]) as u64;
        cnt += 1;
        x += step;
    }
    if cnt == 0 {
        0.0
    } else {
        sum as f32 / (cnt * 3) as f32
    }
}

/// 计算单行水平梯度均值（区分含字/边框的真实 UI 行与纯色背景行）
fn row_horizontal_energy(frame: &Frame, y: u32, x_start: u32, x_end: u32) -> f32 {
    let base = (y as usize) * (frame.width as usize) * 4;
    let step = ((x_end - x_start) / 128).max(1) as usize;
    let mut sum: u64 = 0;
    let mut cnt: u64 = 0;
    let mut x = x_start as usize;
    while x + step < x_end as usize {
        let p0 = base + x * 4;
        let p1 = base + (x + step) * 4;
        sum += frame.data[p0].abs_diff(frame.data[p1]) as u64
            + frame.data[p0 + 1].abs_diff(frame.data[p1 + 1]) as u64
            + frame.data[p0 + 2].abs_diff(frame.data[p1 + 2]) as u64;
        cnt += 1;
        x += step;
    }
    if cnt == 0 {
        0.0
    } else {
        sum as f32 / (cnt * 3) as f32
    }
}

/// 计算单行平均 BGR 颜色（用于判断纯色固定栏与正文背景色差）
fn row_mean_bgr(frame: &Frame, y: u32, x_start: u32, x_end: u32) -> [f32; 3] {
    let base = (y as usize) * (frame.width as usize) * 4;
    let step = ((x_end - x_start) / 64).max(1) as usize;
    let (mut sb, mut sg, mut sr, mut cnt) = (0u64, 0u64, 0u64, 0u64);
    let mut x = x_start as usize;
    while x < x_end as usize {
        let p = base + x * 4;
        sb += frame.data[p] as u64;
        sg += frame.data[p + 1] as u64;
        sr += frame.data[p + 2] as u64;
        cnt += 1;
        x += step;
    }
    if cnt == 0 {
        [0.0; 3]
    } else {
        [
            sb as f32 / cnt as f32,
            sg as f32 / cnt as f32,
            sr as f32 / cnt as f32,
        ]
    }
}

fn color_diff(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()) / 3.0
}

/// 估计正文区的背景色：在 `[y_start..y_end)` 内找水平梯度最低的行（最接近纯背景）求均值，
/// 避免直接拿紧邻静态带的文字行作参照导致纯白留白被误判成异色固定栏。
fn estimate_content_bg(
    frame: &Frame,
    y_start: u32,
    y_end: u32,
    x_start: u32,
    x_end: u32,
) -> [f32; 3] {
    let span = y_end.saturating_sub(y_start);
    if span == 0 {
        return row_mean_bgr(frame, y_start.min(frame.height - 1), x_start, x_end);
    }
    let samples = span.min(24);
    let mut best_y = y_start;
    let mut best_energy = f32::MAX;
    for i in 0..samples {
        let y = y_start + (i * span) / samples;
        let e = row_horizontal_energy(frame, y, x_start, x_end);
        if e < best_energy {
            best_energy = e;
            best_y = y;
        }
    }
    row_mean_bgr(frame, best_y, x_start, x_end)
}

/// 检测相邻两帧的固定顶栏与固定底栏高度。
///
/// 只有当静态带包含真实非纯色 UI 特征（水平纹理，或与正文背景存在明显色差）时
/// 才认定为固定栏，避免把文章上下边缘的纯白留白误当成固定栏裁掉。
fn detect_static_chrome(prev: &Frame, curr: &Frame, x_start: u32, x_end: u32) -> (u32, u32) {
    let max_static = prev.height / 3;
    if max_static < 4 {
        return (0, 0);
    }

    // 顶部静态带
    let mut raw_top = 0u32;
    while raw_top < max_static && row_diff_mad(prev, curr, raw_top, x_start, x_end) <= 2.5 {
        raw_top += 1;
    }

    // 底部静态带
    let mut raw_bottom = 0u32;
    while raw_bottom < max_static {
        let y = prev.height - 1 - raw_bottom;
        if row_diff_mad(prev, curr, y, x_start, x_end) <= 2.5 {
            raw_bottom += 1;
        } else {
            break;
        }
    }

    let mid_start = raw_top.min(prev.height - 1);
    let mid_end = prev.height.saturating_sub(raw_bottom).max(mid_start + 1);
    let content_bg = estimate_content_bg(prev, mid_start, mid_end, x_start, x_end);

    let top_static = if raw_top >= 4 {
        // 找到最靠下的一条有纹理或与正文背景异色的静态行，避免吃掉紧随其后的纯白正文留白
        let mut last_chrome_row: Option<u32> = None;
        for y in 0..raw_top {
            let energy = row_horizontal_energy(prev, y, x_start, x_end);
            let bg_gap = color_diff(row_mean_bgr(prev, y, x_start, x_end), content_bg);
            if energy >= 2.0 || bg_gap >= 12.0 {
                last_chrome_row = Some(y);
            }
        }
        last_chrome_row.map(|y| (y + 1).min(raw_top)).unwrap_or(0)
    } else {
        0
    };

    let bottom_static = if raw_bottom >= 4 {
        let mut top_most_chrome: Option<u32> = None;
        let start_y = prev.height - raw_bottom;
        for y in start_y..prev.height {
            let energy = row_horizontal_energy(prev, y, x_start, x_end);
            let bg_gap = color_diff(row_mean_bgr(prev, y, x_start, x_end), content_bg);
            if energy >= 2.0 || bg_gap >= 12.0 {
                top_most_chrome = Some(y);
                break;
            }
        }
        top_most_chrome.map(|y| prev.height - y).unwrap_or(0)
    } else {
        0
    };

    (top_static, bottom_static)
}

/// 为帧的 `[y_start..y_end)` 区域构建紧凑的 16 桶行特征，加速全范围位移粗搜
fn build_row_profiles(
    frame: &Frame,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
) -> Vec<RowProfile> {
    let row_bytes = (frame.width as usize) * 4;
    let roi_w = (x_end - x_start) as usize;
    let mut profiles = Vec::with_capacity((y_end - y_start) as usize);

    for y in y_start..y_end {
        let base = (y as usize) * row_bytes;
        let mut bins = [[0u8; 3]; PROFILE_BINS];
        for (b, slot) in bins.iter_mut().enumerate() {
            let bx0 = x_start as usize + (b * roi_w) / PROFILE_BINS;
            let bx1 = (x_start as usize + ((b + 1) * roi_w) / PROFILE_BINS).max(bx0 + 1);
            let step = ((bx1 - bx0) / 8).max(1);
            let (mut sb, mut sg, mut sr, mut cnt) = (0u32, 0u32, 0u32, 0u32);
            let mut x = bx0;
            while x < bx1 {
                let p = base + x * 4;
                sb += frame.data[p] as u32;
                sg += frame.data[p + 1] as u32;
                sr += frame.data[p + 2] as u32;
                cnt += 1;
                x += step;
            }
            if let Some(b) = sb.checked_div(cnt) {
                *slot = [
                    b as u8,
                    sg.checked_div(cnt).unwrap_or(0) as u8,
                    sr.checked_div(cnt).unwrap_or(0) as u8,
                ];
            }
        }
        let energy = row_horizontal_energy(frame, y, x_start, x_end);
        profiles.push(RowProfile { bins, energy });
    }
    profiles
}

/// 收集行特征里能量 >= 阈值的行索引（若过多则等距下采样至 `max_count`）
fn collect_textured_rows(profiles: &[RowProfile], max_count: usize) -> Vec<usize> {
    let raw: Vec<usize> = profiles
        .iter()
        .enumerate()
        .filter_map(|(i, p)| if p.energy >= 1.5 { Some(i) } else { None })
        .collect();
    if raw.len() <= max_count {
        return raw;
    }
    (0..max_count)
        .map(|i| raw[(i * raw.len()) / max_count])
        .collect()
}

/// 在有效内容带 `[content_top..content_bottom)` 内搜索垂直向下滚动位移 `dy > 0`
fn find_scroll_offset(
    prev: &Frame,
    curr: &Frame,
    x_start: u32,
    x_end: u32,
    content_top: u32,
    content_bottom: u32,
) -> Option<u32> {
    let content_h = content_bottom.saturating_sub(content_top);
    let min_dy = 4u32;
    let min_overlap = (content_h / 8)
        .clamp(24, 96)
        .min(content_h.saturating_sub(min_dy));
    let max_dy = content_h.saturating_sub(min_overlap);
    if max_dy < min_dy {
        return None;
    }

    let prev_prof = build_row_profiles(prev, x_start, x_end, content_top, content_bottom);
    let curr_prof = build_row_profiles(curr, x_start, x_end, content_top, content_bottom);

    let prev_tex = collect_textured_rows(&prev_prof, 48);
    let curr_tex = collect_textured_rows(&curr_prof, 48);
    let frame_has_texture = !prev_tex.is_empty() || !curr_tex.is_empty();

    // 阶段 1：以 1px 步长粗搜所有候选位移（16 桶特征单帧耗时 <1ms，避免漏掉奇数精确偏移）
    let mut coarse: Vec<(u32, f32)> = Vec::with_capacity((max_dy - min_dy + 1) as usize);
    for dy in min_dy..=max_dy {
        let score = coarse_score(
            &prev_prof,
            &curr_prof,
            &prev_tex,
            &curr_tex,
            frame_has_texture,
            dy as usize,
        );
        if score.is_finite() {
            coarse.push((dy, score));
        }
    }
    coarse.sort_by(|a, b| a.1.total_cmp(&b.1));

    // 取前 8 个彼此间隔 >= 4px 的局部谷底进入 2D 精验
    let mut peaks: Vec<u32> = Vec::with_capacity(8);
    for (cand_dy, _) in coarse {
        if peaks.iter().all(|&p| p.abs_diff(cand_dy) >= 4) {
            peaks.push(cand_dy);
            if peaks.len() >= 8 {
                break;
            }
        }
    }

    // 阶段 2：在候选谷底 ±2px 邻域做 2D 像素级全重叠精验
    let mut best: Option<(u32, VerifyScore)> = None;
    for peak in peaks {
        let lo = peak.saturating_sub(2).max(min_dy);
        let hi = (peak + 2).min(max_dy);
        for cand in lo..=hi {
            if let Some(score) = verify_offset_2d(
                prev,
                curr,
                x_start,
                x_end,
                content_top,
                content_bottom,
                &prev_tex,
                &curr_tex,
                frame_has_texture,
                cand,
            ) {
                let is_better = match best {
                    None => true,
                    Some((best_dy, best_score)) => {
                        // 分数明显更优则取代；若两者误差几乎打平（例如周期性重复行），
                        // 优先选较小 dy（更大重叠面积），避免跳过重复内容
                        if score.combined_mad + 0.8 < best_score.combined_mad {
                            true
                        } else if (score.combined_mad - best_score.combined_mad).abs() <= 0.8 {
                            cand < best_dy
                        } else {
                            false
                        }
                    }
                };
                if is_better {
                    best = Some((cand, score));
                }
            }
        }
    }

    best.map(|(dy, _)| dy)
}

fn profile_row_mad(a: &RowProfile, b: &RowProfile) -> f32 {
    let mut row_err = 0u32;
    for bin in 0..PROFILE_BINS {
        row_err += a.bins[bin][0].abs_diff(b.bins[bin][0]) as u32
            + a.bins[bin][1].abs_diff(b.bins[bin][1]) as u32
            + a.bins[bin][2].abs_diff(b.bins[bin][2]) as u32;
    }
    row_err as f32 / (PROFILE_BINS * 3) as f32
}

/// 利用行特征评估候选位移的加权平均绝对差。
/// 同时抽样均匀行与双方的高纹理行；当整帧有内容但重叠区完全无纹理时直接拒绝，
/// 杜绝纯白页首尾留白互相匹配产生假偏移。
fn coarse_score(
    prev_prof: &[RowProfile],
    curr_prof: &[RowProfile],
    prev_tex: &[usize],
    curr_tex: &[usize],
    frame_has_texture: bool,
    dy: usize,
) -> f32 {
    let overlap = prev_prof.len().saturating_sub(dy);
    if overlap == 0 {
        return f32::INFINITY;
    }

    let mut weighted_err = 0.0f32;
    let mut weight_sum = 0.0f32;
    let mut textured_hits = 0usize;

    {
        let mut eval_row = |r: usize| {
            let a = &prev_prof[r + dy];
            let b = &curr_prof[r];
            let mad = profile_row_mad(a, b);
            let energy = a.energy.max(b.energy);
            if energy >= 1.5 {
                textured_hits += 1;
            }
            let w = (energy * 0.25).clamp(0.25, 5.0);
            weighted_err += mad * w;
            weight_sum += w;
        };

        // 1) 双方落在重叠区内的纹理行（保证稀疏文字行必被检验）
        for &r in curr_tex {
            if r < overlap {
                eval_row(r);
            }
        }
        for &pr in prev_tex {
            if pr >= dy {
                let r = pr - dy;
                if r < overlap {
                    eval_row(r);
                }
            }
        }
    }

    // 整帧有内容但该位移的重叠区毫无纹理 → 纯留白假重叠，直接淘汰
    if frame_has_texture && textured_hits == 0 {
        return f32::INFINITY;
    }

    // 2) 补充均匀采样行覆盖背景与渐变区
    let uniform = overlap.min(20);
    for i in 0..uniform {
        let r = (i * overlap) / uniform;
        let a = &prev_prof[r + dy];
        let b = &curr_prof[r];
        let mad = profile_row_mad(a, b);
        let w = (a.energy.max(b.energy) * 0.25).clamp(0.25, 5.0);
        weighted_err += mad * w;
        weight_sum += w;
    }

    weighted_err / weight_sum.max(1e-6)
}

#[derive(Clone, Copy)]
struct VerifyScore {
    combined_mad: f32,
}

/// 2D 像素级重叠验证：同时校验整体匹配率与纹理像素匹配率
#[allow(clippy::too_many_arguments)]
fn verify_offset_2d(
    prev: &Frame,
    curr: &Frame,
    x_start: u32,
    x_end: u32,
    content_top: u32,
    content_bottom: u32,
    prev_tex: &[usize],
    curr_tex: &[usize],
    frame_has_texture: bool,
    dy: u32,
) -> Option<VerifyScore> {
    let overlap = (content_bottom - content_top).saturating_sub(dy) as usize;
    if overlap == 0 {
        return None;
    }

    // 组合重叠区内的纹理行 + 均匀采样行，去重后做逐像素 2D 验证
    let mut rows: Vec<usize> = Vec::with_capacity(64);
    for &r in curr_tex {
        if r < overlap {
            rows.push(r);
        }
    }
    for &pr in prev_tex {
        if pr >= dy as usize {
            let r = pr - dy as usize;
            if r < overlap {
                rows.push(r);
            }
        }
    }
    let uniform = overlap.min(32);
    for i in 0..uniform {
        rows.push((i * overlap) / uniform);
    }
    rows.sort_unstable();
    rows.dedup();

    let row_bytes = (prev.width as usize) * 4;
    let step_x = ((x_end - x_start) / 240).max(2) as usize;

    let mut total_diff: u64 = 0;
    let mut total_match: u64 = 0;
    let mut total_px: u64 = 0;

    let mut tex_diff: u64 = 0;
    let mut tex_match: u64 = 0;
    let mut tex_px: u64 = 0;

    for r in rows {
        let py = (content_top as usize + dy as usize + r) * row_bytes;
        let cy = (content_top as usize + r) * row_bytes;

        let mut x = x_start as usize;
        while x + step_x < x_end as usize {
            let pp = py + x * 4;
            let cp = cy + x * 4;

            let db = prev.data[pp].abs_diff(curr.data[cp]) as u64;
            let dg = prev.data[pp + 1].abs_diff(curr.data[cp + 1]) as u64;
            let dr = prev.data[pp + 2].abs_diff(curr.data[cp + 2]) as u64;
            let max_d = db.max(dg).max(dr);

            total_diff += db + dg + dr;
            if max_d <= 16 {
                total_match += 1;
            }
            total_px += 1;

            // 与右侧邻点存在明显跳变即视为纹理边缘像素
            let pn = py + (x + step_x) * 4;
            let cn = cy + (x + step_x) * 4;
            let grad_p = prev.data[pp]
                .abs_diff(prev.data[pn])
                .max(prev.data[pp + 1].abs_diff(prev.data[pn + 1]))
                .max(prev.data[pp + 2].abs_diff(prev.data[pn + 2]));
            let grad_c = curr.data[cp]
                .abs_diff(curr.data[cn])
                .max(curr.data[cp + 1].abs_diff(curr.data[cn + 1]))
                .max(curr.data[cp + 2].abs_diff(curr.data[cn + 2]));
            if grad_p.max(grad_c) >= 12 {
                tex_diff += db + dg + dr;
                if max_d <= 20 {
                    tex_match += 1;
                }
                tex_px += 1;
            }

            x += step_x;
        }
    }

    if total_px == 0 {
        return None;
    }

    let overall_mad = total_diff as f32 / (total_px * 3) as f32;
    let overall_ratio = total_match as f32 / total_px as f32;

    if overall_mad > 8.0 || overall_ratio < 0.90 {
        return None;
    }

    // 整帧含内容时，重叠区必须存在足够多的可对齐纹理边缘，防止纯白首尾留白假对齐
    if frame_has_texture && tex_px < 16 {
        return None;
    }

    let combined_mad = if tex_px >= 16 {
        let t_mad = tex_diff as f32 / (tex_px * 3) as f32;
        let t_ratio = tex_match as f32 / tex_px as f32;
        if t_mad > 14.0 || t_ratio < 0.82 {
            return None;
        }
        overall_mad * 0.4 + t_mad * 0.6
    } else {
        overall_mad
    };

    Some(VerifyScore { combined_mad })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成一张带丰富可分辨条纹/文字块的虚拟长页面（BGRA），便于精确切片模拟滚动
    fn make_synthetic_page(width: u32, total_height: u32) -> Vec<u8> {
        let mut data = vec![248u8; (width as usize) * (total_height as usize) * 4];
        for y in 0..total_height {
            // 每 24px 模拟一行不同颜色、不同水平起止位置的「段落文字块」
            let line_idx = y / 24;
            let in_line = y % 24;
            let has_text = (6..16).contains(&in_line);
            let start_x = ((line_idx * 37) % (width / 3).max(1)) + 16;
            let end_x = (width - 36).min(start_x + 120 + ((line_idx * 53) % (width / 2).max(1)));

            for x in 0..width {
                let p = ((y * width + x) * 4) as usize;
                data[p + 3] = 255;
                if has_text && x >= start_x && x < end_x && ((x + line_idx * 7) % 9 < 5) {
                    data[p] = ((line_idx * 41) % 200) as u8;
                    data[p + 1] = ((line_idx * 73 + x) % 180) as u8;
                    data[p + 2] = ((line_idx * 19 + 40) % 210) as u8;
                }
            }
        }
        data
    }

    fn slice_frame(page: &[u8], width: u32, y_offset: u32, height: u32) -> Frame {
        let row_bytes = (width as usize) * 4;
        let start = y_offset as usize * row_bytes;
        let end = (y_offset + height) as usize * row_bytes;
        Frame {
            width,
            height,
            data: page[start..end].to_vec(),
        }
    }

    fn paint_rect(
        frame: &mut Frame,
        x0: u32,
        y0: u32,
        w: u32,
        h: u32,
        color_fn: impl Fn(u32, u32) -> [u8; 3],
    ) {
        for y in y0..(y0 + h).min(frame.height) {
            for x in x0..(x0 + w).min(frame.width) {
                let p = ((y * frame.width + x) * 4) as usize;
                let c = color_fn(x, y);
                frame.data[p] = c[0];
                frame.data[p + 1] = c[1];
                frame.data[p + 2] = c[2];
                frame.data[p + 3] = 255;
            }
        }
    }

    #[test]
    fn stitches_normal_vertical_scroll_accurately() {
        let w = 320;
        let vh = 240;
        let page = make_synthetic_page(w, 800);

        let f0 = slice_frame(&page, w, 0, vh);
        let mut stitcher = ScrollStitcher::new(f0).unwrap();

        let out1 = stitcher.push_frame(slice_frame(&page, w, 120, vh)).unwrap();
        assert_eq!(
            out1,
            StitchOutcome::Stitched {
                added_rows: 120,
                total_height: 360,
            }
        );

        let out2 = stitcher.push_frame(slice_frame(&page, w, 290, vh)).unwrap();
        assert_eq!(
            out2,
            StitchOutcome::Stitched {
                added_rows: 170,
                total_height: 530,
            }
        );

        assert_eq!(stitcher.frame_count(), 3);
        let final_frame = stitcher.to_frame();
        assert_eq!(final_frame.height, 530);
        // 与原图前 530 行逐字节一致
        assert_eq!(final_frame.data, page[..530 * (w as usize) * 4]);
    }

    #[test]
    fn skips_unchanged_frame() {
        let w = 240;
        let vh = 200;
        let page = make_synthetic_page(w, 400);
        let f0 = slice_frame(&page, w, 0, vh);
        let mut stitcher = ScrollStitcher::new(f0.clone()).unwrap();

        let out = stitcher.push_frame(f0).unwrap();
        assert_eq!(out, StitchOutcome::Unchanged);
        assert_eq!(stitcher.height(), vh);
        assert_eq!(stitcher.frame_count(), 1);
    }

    #[test]
    fn handles_sticky_header_and_footer_without_duplication() {
        let w = 360;
        let vh = 300;
        let header_h = 40;
        let footer_h = 36;
        let content_h = vh - header_h - footer_h;
        let page = make_synthetic_page(w, 900);

        let make_view = |scroll_y: u32| -> Frame {
            let mut f = slice_frame(&page, w, scroll_y, vh);
            // 固定深蓝顶栏（带文字条纹纹理）
            paint_rect(&mut f, 0, 0, w, header_h, |x, y| {
                if (12..26).contains(&y) && (20..120).contains(&x) && x % 5 < 3 {
                    [255, 255, 255]
                } else {
                    [180, 90, 30]
                }
            });
            // 固定灰底栏（带分隔线与按钮纹理）
            paint_rect(&mut f, 0, vh - footer_h, w, footer_h, |x, y| {
                let rel_y = y - (vh - footer_h);
                if rel_y == 0 {
                    [160, 160, 160]
                } else if (10..24).contains(&rel_y) && (w - 90..w - 20).contains(&x) {
                    [240, 120, 40]
                } else {
                    [235, 235, 235]
                }
            });
            f
        };

        let mut stitcher = ScrollStitcher::new(make_view(0)).unwrap();
        let out1 = stitcher.push_frame(make_view(100)).unwrap();
        assert_eq!(
            out1,
            StitchOutcome::Stitched {
                added_rows: 100,
                total_height: vh + 100,
            }
        );

        let out2 = stitcher.push_frame(make_view(200)).unwrap();
        assert_eq!(
            out2,
            StitchOutcome::Stitched {
                added_rows: 100,
                total_height: vh + 200,
            }
        );

        // 验证中间区域没有重复出现固定底栏，只有画布最底部保留了一份
        let result = stitcher.to_frame();
        assert_eq!(result.height, vh + 200);
        let mid_y = header_h + content_h + 10;
        let mid_px = &result.data[((mid_y * w + w - 50) * 4) as usize..];
        // 不是固定底栏按钮颜色 [240, 120, 40]
        assert_ne!(&mid_px[..3], &[240, 120, 40]);
        // 最底部仍然保留固定底栏按钮
        let bot_y = result.height - footer_h + 15;
        let bot_px = &result.data[((bot_y * w + w - 50) * 4) as usize..];
        assert_eq!(&bot_px[..3], &[240, 120, 40]);
    }

    #[test]
    fn ignores_moving_right_scrollbar() {
        let w = 360;
        let vh = 260;
        let page = make_synthetic_page(w, 700);

        let mut f0 = slice_frame(&page, w, 0, vh);
        let mut f1 = slice_frame(&page, w, 110, vh);
        // 右侧 14px 滚动条槽 + 不同位置的滑块
        paint_rect(&mut f0, w - 14, 0, 14, vh, |_, y| {
            if (10..70).contains(&y) {
                [110, 110, 110]
            } else {
                [240, 240, 240]
            }
        });
        paint_rect(&mut f1, w - 14, 0, 14, vh, |_, y| {
            if (90..150).contains(&y) {
                [110, 110, 110]
            } else {
                [240, 240, 240]
            }
        });

        let mut stitcher = ScrollStitcher::new(f0).unwrap();
        let out = stitcher.push_frame(f1).unwrap();
        assert_eq!(
            out,
            StitchOutcome::Stitched {
                added_rows: 110,
                total_height: vh + 110,
            }
        );
    }

    #[test]
    fn returns_no_overlap_and_preserves_canvas_on_overscroll() {
        let w = 320;
        let vh = 200;
        let page = make_synthetic_page(w, 800);

        let mut stitcher = ScrollStitcher::new(slice_frame(&page, w, 0, vh)).unwrap();
        // 一次跳过整整 450px（远超视口 200px），完全无重叠
        let out = stitcher.push_frame(slice_frame(&page, w, 450, vh)).unwrap();
        assert_eq!(out, StitchOutcome::NoOverlap);
        assert_eq!(stitcher.height(), vh);
        assert_eq!(stitcher.frame_count(), 1);

        // 用户稍微回滚到有重叠的位置，应能正常接着拼
        let out2 = stitcher.push_frame(slice_frame(&page, w, 90, vh)).unwrap();
        assert_eq!(
            out2,
            StitchOutcome::Stitched {
                added_rows: 90,
                total_height: vh + 90,
            }
        );
    }

    #[test]
    fn enforces_max_height_cap() {
        let w = 240;
        let vh = 200;
        let page = make_synthetic_page(w, 600);

        let mut stitcher =
            ScrollStitcher::with_max_height(slice_frame(&page, w, 0, vh), 260).unwrap();
        let out = stitcher.push_frame(slice_frame(&page, w, 100, vh)).unwrap();
        assert_eq!(out, StitchOutcome::MaxHeightReached { total_height: 260 });
        assert_eq!(stitcher.height(), 260);

        // 达到上限后再推新帧直接返回上限状态
        let out2 = stitcher.push_frame(slice_frame(&page, w, 160, vh)).unwrap();
        assert_eq!(out2, StitchOutcome::MaxHeightReached { total_height: 260 });
    }

    #[test]
    fn encodes_preview_jpeg_successfully() {
        let w = 640;
        let vh = 400;
        let page = make_synthetic_page(w, 800);
        let mut stitcher = ScrollStitcher::new(slice_frame(&page, w, 0, vh)).unwrap();
        let _ = stitcher.push_frame(slice_frame(&page, w, 200, vh)).unwrap();

        let b64 = stitcher.encode_preview_jpeg(200, 1600).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&b64)
            .unwrap();
        // JPEG SOI 魔数 0xFF 0xD8
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn sparse_white_document_aligns_text_and_rejects_mismatched_pages() {
        let w = 360;
        let vh = 280;
        // 90%+ 纯白页面，仅在稀疏高度处有几条深色文字带（测试纯白留白不被误判为固定栏或假对齐）
        let mut page = vec![255u8; (w as usize) * 900 * 4];
        let mut draw_line = |y0: u32, x0: u32, len: u32, shade: u8| {
            for y in y0..(y0 + 10) {
                for x in x0..(x0 + len).min(w - 30) {
                    if (x + y) % 4 < 3 {
                        let p = ((y * w + x) * 4) as usize;
                        page[p] = shade;
                        page[p + 1] = shade;
                        page[p + 2] = shade;
                    }
                }
            }
        };
        draw_line(50, 30, 140, 20);
        draw_line(140, 80, 160, 30);
        draw_line(220, 40, 180, 25);
        draw_line(310, 60, 150, 35);
        draw_line(600, 100, 120, 15);
        draw_line(720, 40, 200, 25);

        let mut stitcher = ScrollStitcher::new(slice_frame(&page, w, 0, vh)).unwrap();
        // 正常向下滚 85px：重叠区包含 y=140 与 y=220 两条稀疏文字，应精确拼上 85px
        let out = stitcher.push_frame(slice_frame(&page, w, 85, vh)).unwrap();
        assert_eq!(
            out,
            StitchOutcome::Stitched {
                added_rows: 85,
                total_height: vh + 85,
            }
        );

        // 完全不重叠的纯白稀疏页（y=560..840）：不得白底对白底误拼
        let out_far = stitcher.push_frame(slice_frame(&page, w, 560, vh)).unwrap();
        assert_eq!(out_far, StitchOutcome::NoOverlap);
        assert_eq!(stitcher.height(), vh + 85);
    }

    #[test]
    fn ignores_upward_scroll_and_resumes_downward() {
        let w = 320;
        let vh = 240;
        let page = make_synthetic_page(w, 800);

        let mut stitcher = ScrollStitcher::new(slice_frame(&page, w, 0, vh)).unwrap();
        assert_eq!(
            stitcher.push_frame(slice_frame(&page, w, 120, vh)).unwrap(),
            StitchOutcome::Stitched {
                added_rows: 120,
                total_height: vh + 120,
            }
        );

        // 用户往回滚到 y=60：不应反向拼接
        assert_eq!(
            stitcher.push_frame(slice_frame(&page, w, 60, vh)).unwrap(),
            StitchOutcome::NoOverlap
        );
        assert_eq!(stitcher.height(), vh + 120);

        // 继续向下滚过 120 到 y=210：无缝恢复拼接
        assert_eq!(
            stitcher.push_frame(slice_frame(&page, w, 210, vh)).unwrap(),
            StitchOutcome::Stitched {
                added_rows: 90,
                total_height: vh + 210,
            }
        );
    }

    #[test]
    fn handles_small_and_large_scroll_steps() {
        let w = 320;
        let vh = 240;
        let page = make_synthetic_page(w, 900);

        let mut stitcher = ScrollStitcher::new(slice_frame(&page, w, 0, vh)).unwrap();
        // 极小步长 12px
        assert_eq!(
            stitcher.push_frame(slice_frame(&page, w, 12, vh)).unwrap(),
            StitchOutcome::Stitched {
                added_rows: 12,
                total_height: vh + 12,
            }
        );
        // 较大步长 180px（占视口 75%）
        assert_eq!(
            stitcher.push_frame(slice_frame(&page, w, 192, vh)).unwrap(),
            StitchOutcome::Stitched {
                added_rows: 180,
                total_height: vh + 192,
            }
        );
    }
}
