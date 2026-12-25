pub use crate::text::TextEngine;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Pen,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Highlighter,
    Text,
    Mosaic,
    Blur,
}

impl Tool {
    pub const ALL: [Tool; 9] = [
        Tool::Pen,
        Tool::Line,
        Tool::Arrow,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Highlighter,
        Tool::Text,
        Tool::Mosaic,
        Tool::Blur,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Pen => "画笔",
            Tool::Line => "直线",
            Tool::Arrow => "箭头",
            Tool::Rectangle => "矩形",
            Tool::Ellipse => "椭圆",
            Tool::Highlighter => "高亮",
            Tool::Text => "文字",
            Tool::Mosaic => "马赛克",
            Tool::Blur => "模糊",
        }
    }

    pub fn from_key(key: &str) -> Option<Tool> {
        Some(match key.to_ascii_lowercase().as_str() {
            "p" => Tool::Pen,
            "l" => Tool::Line,
            "a" => Tool::Arrow,
            "r" => Tool::Rectangle,
            "e" => Tool::Ellipse,
            "h" => Tool::Highlighter,
            "t" => Tool::Text,
            "m" => Tool::Mosaic,
            "b" => Tool::Blur,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FontFamily {
    Sans,
    Serif,
    Mono,
}

impl FontFamily {
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub color: [u8; 3],
    pub stroke_width: f32,
    pub opacity: f32,
    pub font_size: f32,
    pub font_family: FontFamily,
    pub bold: bool,
    pub italic: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            color: [0xFF, 0x3B, 0x30],
            stroke_width: 3.0,
            opacity: 1.0,
            font_size: 16.0,
            font_family: FontFamily::Sans,
            bold: false,
            italic: false,
        }
    }
}

pub const PALETTE: [[u8; 3]; 9] = [
    [0xFF, 0x3B, 0x30],
    [0xFF, 0x95, 0x00],
    [0xFF, 0xCC, 0x00],
    [0x34, 0xC7, 0x59],
    [0x00, 0x7A, 0xFF],
    [0x58, 0x56, 0xD6],
    [0xAF, 0x52, 0xDE],
    [0x00, 0x00, 0x00],
    [0xFF, 0xFF, 0xFF],
];
pub const STROKE_WIDTHS: [f32; 3] = [2.0, 4.0, 8.0];
pub const OPACITIES: [f32; 3] = [1.0, 0.7, 0.4];
pub const FONT_SIZES: [f32; 3] = [16.0, 24.0, 32.0];

#[derive(Clone, Debug)]
pub struct Annotation {
    pub tool: Tool,
    /// 全局物理坐标。文字标注的 start 是文本左上角
    pub start: (f64, f64),
    pub end: (f64, f64),
    pub points: Vec<(f64, f64)>,
    pub text: String,
    pub color: [u8; 3],
    pub stroke_width: f32,
    pub opacity: f32,
    pub font_size: f32,
    pub font_family: FontFamily,
    pub bold: bool,
    pub italic: bool,
    /// 文字标注旋转角度（度，顺时针为正），绕文本框中心旋转
    pub rotation: f64,
    /// 文字标注水平/垂直镜像（在文本框局部坐标系内翻转）
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Annotation {
    pub fn new(tool: Tool, start: (f64, f64), style: &Style) -> Self {
        Self {
            tool,
            start,
            end: start,
            points: if matches!(tool, Tool::Pen | Tool::Highlighter) {
                vec![start]
            } else {
                Vec::new()
            },
            text: String::new(),
            color: style.color,
            stroke_width: style.stroke_width,
            opacity: style.opacity,
            font_size: style.font_size,
            font_family: style.font_family,
            bold: style.bold,
            italic: style.italic,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
        }
    }

    pub fn effective_stroke(&self) -> f32 {
        match self.tool {
            Tool::Highlighter => (20.0 * self.stroke_width / 3.0).clamp(6.0, 60.0),
            _ => self.stroke_width.max(1.0),
        }
    }

    pub fn alpha(&self) -> f32 {
        match self.tool {
            Tool::Highlighter => self.opacity * 0.4,
            _ => self.opacity,
        }
    }

    pub fn bounds(&self, engine: &mut TextEngine) -> (f64, f64, f64, f64) {
        let pad = self.effective_stroke() as f64 / 2.0 + 2.0;
        let expand = |x0: f64, y0: f64, x1: f64, y1: f64, p: f64| {
            (
                x0.min(x1) - p,
                y0.min(y1) - p,
                (x1 - x0).abs() + p * 2.0,
                (y1 - y0).abs() + p * 2.0,
            )
        };
        match self.tool {
            Tool::Pen | Tool::Highlighter => {
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for &(x, y) in &self.points {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                if self.points.is_empty() {
                    return (self.start.0, self.start.1, 1.0, 1.0);
                }
                (
                    min_x - pad,
                    min_y - pad,
                    (max_x - min_x) + pad * 2.0,
                    (max_y - min_y) + pad * 2.0,
                )
            }
            Tool::Line => expand(self.start.0, self.start.1, self.end.0, self.end.1, pad),
            Tool::Arrow => {
                let extra = 15.0 * (self.stroke_width.max(3.0) as f64 / 3.0) + pad;
                expand(self.start.0, self.start.1, self.end.0, self.end.1, extra)
            }
            Tool::Rectangle | Tool::Ellipse => {
                expand(self.start.0, self.start.1, self.end.0, self.end.1, pad)
            }
            Tool::Mosaic | Tool::Blur => expand(self.start.0, self.start.1, self.end.0, self.end.1, 0.0),
            Tool::Text => {
                let (w, h) = engine.measure(
                    &self.text,
                    self.font_size,
                    self.font_family,
                    self.bold,
                    self.italic,
                );
                let (tw, th, ox, oy) = text_bitmap_geometry(w.max(1.0), h.max(1.0), self.rotation);
                (
                    self.start.0 + ox,
                    self.start.1 + oy,
                    tw as f64,
                    th as f64,
                )
            }
        }
    }

    pub fn contains(&self, p: (f64, f64), engine: &mut TextEngine) -> bool {
        if self.tool == Tool::Text {
            let (w, h) = engine.measure(
                &self.text,
                self.font_size,
                self.font_family,
                self.bold,
                self.italic,
            );
            let (w, h) = (w.max(1.0), h.max(1.0));
            let cx = self.start.0 + w / 2.0;
            let cy = self.start.1 + h / 2.0;
            let r = self.rotation.to_radians();
            let (s, c) = (r.sin(), r.cos());
            let dx = p.0 - cx;
            let dy = p.1 - cy;
            // 逆旋转到文本局部坐标后再加命中容差
            let lx = dx * c + dy * s;
            let ly = -dx * s + dy * c;
            return lx.abs() <= w / 2.0 + 5.0 && ly.abs() <= h / 2.0 + 5.0;
        }
        let (bx, by, bw, bh) = self.bounds(engine);
        let padding = 5.0;
        p.0 >= bx - padding
            && p.0 <= bx + bw + padding
            && p.1 >= by - padding
            && p.1 <= by + bh + padding
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        self.start.0 += dx;
        self.start.1 += dy;
        self.end.0 += dx;
        self.end.1 += dy;
        for p in &mut self.points {
            p.0 += dx;
            p.1 += dy;
        }
    }

    /// 把标注写入预览/图层用的透明叠加层（预乘 BGRA）
    pub fn build_layer(
        &self,
        source: &dyn Fn(f64, f64) -> [u8; 3],
        engine: &mut TextEngine,
    ) -> Layer {
        if self.tool == Tool::Text {
            let (tw, th, text_px) = engine.rasterize(
                &self.text,
                self.font_size,
                self.font_family,
                self.bold,
                self.italic,
                self.color,
                self.opacity,
            );
            let (pixels, lw, lh, dx, dy) = transform_text_bitmap(
                &text_px,
                tw,
                th,
                self.rotation,
                self.flip_h,
                self.flip_v,
            );
            return Layer {
                x: self.start.0 + dx,
                y: self.start.1 + dy,
                width: lw,
                height: lh,
                pixels,
            };
        }
        let (bx, by, bw, bh) = self.bounds(engine);
        let w = bw.ceil().max(1.0) as u32;
        let h = bh.ceil().max(1.0) as u32;
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        let ox = bx;
        let oy = by;
        let to_local = |x: f64, y: f64| (x - ox, y - oy);
        match self.tool {
            Tool::Pen | Tool::Highlighter => {
                let pts: Vec<(f64, f64)> = self.points.iter().map(|&(x, y)| to_local(x, y)).collect();
                stroke_polyline(&mut pixels, w, h, &pts, self.effective_stroke(), self.color, self.alpha());
            }
            Tool::Line => {
                let (x0, y0) = to_local(self.start.0, self.start.1);
                let (x1, y1) = to_local(self.end.0, self.end.1);
                stroke_segments(
                    &mut pixels,
                    w,
                    h,
                    &[((x0, y0), (x1, y1))],
                    self.stroke_width,
                    self.color,
                    self.opacity,
                );
            }
            Tool::Arrow => {
                let (x0, y0) = to_local(self.start.0, self.start.1);
                let (x1, y1) = to_local(self.end.0, self.end.1);
                let dx = x1 - x0;
                let dy = y1 - y0;
                let angle = dy.atan2(dx);
                let head = 15.0 * (self.stroke_width.max(3.0) as f64 / 3.0);
                let mut segs = vec![((x0, y0), (x1, y1))];
                for sign in [-1.0f64, 1.0] {
                    let a = angle + sign * std::f64::consts::FRAC_PI_6;
                    segs.push(((x1, y1), (x1 - head * a.cos(), y1 - head * a.sin())));
                }
                stroke_segments(
                    &mut pixels,
                    w,
                    h,
                    &segs,
                    self.stroke_width,
                    self.color,
                    self.opacity,
                );
            }
            Tool::Rectangle => {
                let (x0, y0) = to_local(self.start.0.min(self.end.0), self.start.1.min(self.end.1));
                let (x1, y1) = to_local(self.start.0.max(self.end.0), self.start.1.max(self.end.1));
                let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)];
                stroke_polyline(&mut pixels, w, h, &corners, self.stroke_width, self.color, self.opacity);
            }
            Tool::Ellipse => {
                let cx = (self.start.0 + self.end.0) / 2.0 - ox;
                let cy = (self.start.1 + self.end.1) / 2.0 - oy;
                let rx = (self.end.0 - self.start.0).abs() / 2.0;
                let ry = (self.end.1 - self.start.1).abs() / 2.0;
                if rx >= 0.5 && ry >= 0.5 {
                    let steps = (((rx + ry) * 1.5) as usize).clamp(24, 512);
                    let mut pts = Vec::with_capacity(steps + 1);
                    for i in 0..=steps {
                        let t = i as f64 / steps as f64 * std::f64::consts::TAU;
                        pts.push((cx + rx * t.cos(), cy + ry * t.sin()));
                    }
                    stroke_polyline(&mut pixels, w, h, &pts, self.stroke_width, self.color, self.opacity);
                }
            }
            Tool::Mosaic | Tool::Blur => {
                let block = if self.tool == Tool::Mosaic { 12.0 } else { 8.0 };
                let x = self.start.0.min(self.end.0);
                let y = self.start.1.min(self.end.1);
                let bw_f = (self.end.0 - self.start.0).abs();
                let bh_f = (self.end.1 - self.start.1).abs();
                if bw_f >= 1.0 && bh_f >= 1.0 {
                    let mut by = 0.0f64;
                    while by < bh_f {
                        let mut bx_f = 0.0f64;
                        while bx_f < bw_f {
                            let rgb = source(x + bx_f + block / 2.0, y + by + block / 2.0);
                            let x0 = ((x + bx_f) - ox).floor() as i32;
                            let y0 = ((y + by) - oy).floor() as i32;
                            let x1 = ((x + bx_f + block.min(bw_f - bx_f)) - ox).ceil() as i32;
                            let y1 = ((y + by + block.min(bh_f - by)) - oy).ceil() as i32;
                            for py in y0.max(0)..y1.min(h as i32) {
                                for px in x0.max(0)..x1.min(w as i32) {
                                    set_pixel(&mut pixels, w, px as u32, py as u32, rgb, 1.0);
                                }
                            }
                            bx_f += block;
                        }
                        by += block;
                    }
                }
            }
            Tool::Text => {}
        }
        Layer {
            x: ox,
            y: oy,
            width: w,
            height: h,
            pixels,
        }
    }
}

fn round_extent(v: f64) -> f64 {
    let r = v.round();
    if (v - r).abs() < 1e-6 {
        r
    } else {
        v
    }
}

/// 文字位图绕中心旋转后的整数尺寸与相对锚点偏移（保持文本框中心不变）
pub fn text_bitmap_geometry(w: f64, h: f64, rotation_deg: f64) -> (u32, u32, f64, f64) {
    let deg = rotation_deg.rem_euclid(360.0);
    let rounded = deg.round();
    let (sw, sh) = if (deg - rounded).abs() < 1e-6 && (rounded as i64) % 90 == 0 {
        match (rounded as i64 / 90).rem_euclid(4) {
            0 | 2 => (w, h),
            _ => (h, w),
        }
    } else {
        let r = deg.to_radians();
        let (s, c) = (r.sin().abs(), r.cos().abs());
        (w * c + h * s, w * s + h * c)
    };
    let tw = round_extent(sw).ceil().max(1.0) as u32;
    let th = round_extent(sh).ceil().max(1.0) as u32;
    let ox = (w - tw as f64) / 2.0;
    let oy = (h - th as f64) / 2.0;
    (tw, th, ox, oy)
}

fn flip_bitmap(src: &[u8], w: u32, h: u32, flip_h: bool, flip_v: bool) -> Vec<u8> {
    if !flip_h && !flip_v {
        return src.to_vec();
    }
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            let sx = if flip_h { w - 1 - x } else { x };
            let sy = if flip_v { h - 1 - y } else { y };
            let si = ((sy * w + sx) * 4) as usize;
            let di = ((y * w + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

fn rotate_cw(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let (dw, dh) = (h, w);
    for yd in 0..dh {
        for xd in 0..dw {
            let xs = yd;
            let ys = h - 1 - xd;
            let si = ((ys * w + xs) * 4) as usize;
            let di = ((yd * dw + xd) * 4) as usize;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

/// 对文字像素图层应用镜像与绕中心旋转（度，顺时针）。
/// 返回 (像素, 宽, 高, 相对原锚点的层左上角偏移 dx, dy)。
pub fn transform_text_bitmap(
    src: &[u8],
    w: u32,
    h: u32,
    rotation_deg: f64,
    flip_h: bool,
    flip_v: bool,
) -> (Vec<u8>, u32, u32, f64, f64) {
    if w == 0 || h == 0 || src.len() < (w as usize * h as usize * 4) {
        return (vec![0u8; 4], 1, 1, 0.0, 0.0);
    }
    let deg = rotation_deg.rem_euclid(360.0);
    let rounded = deg.round();
    let quadrant = (deg - rounded).abs() < 1e-6 && (rounded as i64) % 90 == 0;
    let (tw, th, ox, oy) = text_bitmap_geometry(w as f64, h as f64, rotation_deg);
    if quadrant {
        let mut pixels = flip_bitmap(src, w, h, flip_h, flip_v);
        let steps = (rounded as i64).rem_euclid(360) / 90;
        let (mut cw, mut ch) = (w, h);
        for _ in 0..steps {
            pixels = rotate_cw(&pixels, cw, ch);
            std::mem::swap(&mut cw, &mut ch);
        }
        return (pixels, tw, th, ox, oy);
    }
    // 任意角度：按输出像素中心做逆变换双线性采样（预乘 BGRA）
    let theta = deg.to_radians();
    let (sin_t, cos_t) = (theta.sin(), theta.cos());
    let (w_f, h_f) = (w as f64, h as f64);
    let (cx, cy) = (w_f / 2.0, h_f / 2.0);
    let mut out = vec![0u8; tw as usize * th as usize * 4];
    let sample = |x: i32, y: i32| -> [f64; 4] {
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
            return [0.0; 4];
        }
        let i = ((y as u32 * w + x as u32) * 4) as usize;
        [
            src[i] as f64,
            src[i + 1] as f64,
            src[i + 2] as f64,
            src[i + 3] as f64,
        ]
    };
    for j in 0..th {
        for i in 0..tw {
            let qx = ox + i as f64 + 0.5 - cx;
            let qy = oy + j as f64 + 0.5 - cy;
            let mut ux = qx * cos_t + qy * sin_t;
            let mut uy = -qx * sin_t + qy * cos_t;
            if flip_h {
                ux = -ux;
            }
            if flip_v {
                uy = -uy;
            }
            let sx = cx + ux - 0.5;
            let sy = cy + uy - 0.5;
            if sx < -0.5 || sy < -0.5 || sx > w_f - 0.5 || sy > h_f - 0.5 {
                continue;
            }
            let x0 = sx.floor() as i32;
            let y0 = sy.floor() as i32;
            let fx = sx - x0 as f64;
            let fy = sy - y0 as f64;
            let p00 = sample(x0, y0);
            let p10 = sample(x0 + 1, y0);
            let p01 = sample(x0, y0 + 1);
            let p11 = sample(x0 + 1, y0 + 1);
            let di = ((j * tw + i) * 4) as usize;
            for c in 0..4 {
                let top = p00[c] * (1.0 - fx) + p10[c] * fx;
                let bot = p01[c] * (1.0 - fx) + p11[c] * fx;
                out[di + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    (out, tw, th, ox, oy)
}

#[derive(Clone)]
pub struct Layer {
    pub x: f64,
    pub y: f64,
    pub width: u32,
    pub height: u32,
    /// 预乘 BGRA
    pub pixels: Vec<u8>,
}

/// 预乘 BGRA -> 直通 BGRA，供 GPUI RenderImage 使用
fn unpremultiply_bgra(pixels: &[u8]) -> Vec<u8> {
    let mut out = pixels.to_vec();
    for px in out.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 0 || a == 255 {
            continue;
        }
        for c in 0..3 {
            px[c] = ((px[c] as u32 * 255 + a / 2) / a).min(255) as u8;
        }
    }
    out
}

impl Layer {
    pub fn to_image(&self) -> Arc<gpui::RenderImage> {
        // GPUI RenderImage 按直通 BGRA 解释像素并在 GPU 端再乘 alpha；
        // 图层内部保存预乘 BGRA（供合图导出），这里必须先反预乘，否则半透明笔迹会二次压暗
        let pixels = unpremultiply_bgra(&self.pixels);
        let buffer = image::RgbaImage::from_raw(self.width, self.height, pixels)
            .unwrap_or_else(|| image::RgbaImage::new(1, 1));
        Arc::new(gpui::RenderImage::new(smallvec::SmallVec::from_vec(vec![
            image::Frame::new(buffer),
        ])))
    }
}

fn set_pixel(buf: &mut [u8], w: u32, x: u32, y: u32, rgb: [u8; 3], alpha: f32) {
    let idx = (y as usize * w as usize + x as usize) * 4;
    if idx + 3 >= buf.len() {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    for c in 0..3 {
        // 图层像素为预乘 BGRA
        let src = rgb[2 - c] as f32 * a;
        let dst = buf[idx + c] as f32;
        buf[idx + c] = (src + dst * inv).min(255.0).round() as u8;
    }
    let dst_a = buf[idx + 3] as f32;
    buf[idx + 3] = (a * 255.0 + dst_a * inv).min(255.0).round() as u8;
}

/// 向覆盖率掩码写入一段圆头胶囊笔画，取最大值避免相邻段重叠处变深
fn coverage_segment(
    mask: &mut [u8],
    w: u32,
    h: u32,
    p0: (f64, f64),
    p1: (f64, f64),
    width: f32,
) {
    if w == 0 || h == 0 {
        return;
    }
    let half = width.max(1.0) as f64 / 2.0;
    let min_x = ((p0.0.min(p1.0) - half - 1.0).floor() as i32).max(0);
    let max_x = ((p0.0.max(p1.0) + half + 1.0).ceil() as i32).min(w as i32 - 1);
    let min_y = ((p0.1.min(p1.1) - half - 1.0).floor() as i32).max(0);
    let max_y = ((p0.1.max(p1.1) + half + 1.0).ceil() as i32).min(h as i32 - 1);
    let dx = p1.0 - p0.0;
    let dy = p1.1 - p0.1;
    let len_sq = dx * dx + dy * dy;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let t = if len_sq <= 1e-9 {
                0.0
            } else {
                (((px - p0.0) * dx + (py - p0.1) * dy) / len_sq).clamp(0.0, 1.0)
            };
            let cx = p0.0 + t * dx;
            let cy = p0.1 + t * dy;
            let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            let coverage = (half + 0.5 - dist).clamp(0.0, 1.0) as f32;
            if coverage > 0.0 {
                let v = (coverage * 255.0).round().clamp(0.0, 255.0) as u8;
                let idx = y as usize * w as usize + x as usize;
                if v > mask[idx] {
                    mask[idx] = v;
                }
            }
        }
    }
}

/// 一组线段共用一份覆盖率掩码，最后按像素混合一次：
/// 这样折线拐点、箭头尖端、闭合矩形/椭圆都不会因重复叠加出现一串深浅不一的圆点。
#[allow(clippy::too_many_arguments)]
fn stroke_segments(
    buf: &mut [u8],
    w: u32,
    h: u32,
    segments: &[((f64, f64), (f64, f64))],
    width: f32,
    rgb: [u8; 3],
    opacity: f32,
) {
    if segments.is_empty() || w == 0 || h == 0 {
        return;
    }
    let mut mask = vec![0u8; w as usize * h as usize];
    for &(p0, p1) in segments {
        coverage_segment(&mut mask, w, h, p0, p1, width);
    }
    for y in 0..h {
        let row = y as usize * w as usize;
        for x in 0..w {
            let m = mask[row + x as usize];
            if m == 0 {
                continue;
            }
            set_pixel(buf, w, x, y, rgb, opacity * (m as f32 / 255.0));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_polyline(
    buf: &mut [u8],
    w: u32,
    h: u32,
    pts: &[(f64, f64)],
    width: f32,
    rgb: [u8; 3],
    opacity: f32,
) {
    if pts.is_empty() {
        return;
    }
    if pts.len() == 1 {
        stroke_segments(buf, w, h, &[(pts[0], pts[0])], width, rgb, opacity);
        return;
    }
    let segs: Vec<((f64, f64), (f64, f64))> = pts.windows(2).map(|p| (p[0], p[1])).collect();
    stroke_segments(buf, w, h, &segs, width, rgb, opacity);
}

pub enum TilePixels {
    Gpu(Arc<gpui::RenderImage>),
    Cpu(Arc<Vec<u8>>),
}

pub struct SourceTile {
    /// 全局物理矩形 (x, y, w, h)
    pub rect: (f64, f64, f64, f64),
    pub px_width: u32,
    pub px_height: u32,
    pub pixels: TilePixels,
}

impl SourceTile {
    fn bytes(&self) -> Option<&[u8]> {
        match &self.pixels {
            TilePixels::Gpu(img) => img.as_bytes(0),
            TilePixels::Cpu(bytes) => Some(bytes.as_slice()),
        }
    }

    fn sample_rgb(&self, gx: f64, gy: f64) -> Option<[u8; 3]> {
        let (rx, ry, rw, rh) = self.rect;
        if rw <= 0.0 || rh <= 0.0 || gx < rx || gy < ry || gx >= rx + rw || gy >= ry + rh {
            return None;
        }
        let sx = (((gx - rx) / rw) * self.px_width as f64).floor() as i64;
        let sy = (((gy - ry) / rh) * self.px_height as f64).floor() as i64;
        let sx = sx.clamp(0, self.px_width as i64 - 1);
        let sy = sy.clamp(0, self.px_height as i64 - 1);
        let bytes = self.bytes()?;
        let idx = (sy as usize * self.px_width as usize + sx as usize) * 4;
        if idx + 3 >= bytes.len() {
            return None;
        }
        Some([bytes[idx + 2], bytes[idx + 1], bytes[idx]])
    }
}

pub fn sample_source(tiles: &[SourceTile], gx: f64, gy: f64) -> [u8; 3] {
    for tile in tiles {
        if let Some(rgb) = tile.sample_rgb(gx, gy) {
            return rgb;
        }
    }
    [0, 0, 0]
}

/// 合成选区（含标注时为最终合图），返回 BGRA 不透明像素
pub fn compose_selection(
    tiles: &[SourceTile],
    rect: (f64, f64, f64, f64),
    layers: &[Layer],
    with_annotations: bool,
) -> Result<Vec<u8>, String> {
    let (rx, ry, rw, rh) = rect;
    if !rx.is_finite() || !ry.is_finite() || !rw.is_finite() || !rh.is_finite() || rw < 1.0 || rh < 1.0 {
        return Err("无效的选区尺寸".to_string());
    }
    let out_w = rw.round() as u32;
    let out_h = rh.round() as u32;
    if out_w == 0 || out_h == 0 || out_w > 16384 || out_h > 16384 {
        return Err("选区尺寸超出上限".to_string());
    }
    let len = (out_w as usize)
        .checked_mul(out_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "选区尺寸溢出".to_string())?;
    if len > 256 * 1024 * 1024 {
        return Err("选区过大".to_string());
    }
    let mut out = vec![0u8; len];
    for oy in 0..out_h {
        let gy = ry + oy as f64 + 0.5;
        for ox in 0..out_w {
            let gx = rx + ox as f64 + 0.5;
            let dst = (oy as usize * out_w as usize + ox as usize) * 4;
            let mut found = false;
            for tile in tiles {
                let (tx, ty, tw, th) = tile.rect;
                if tw <= 0.0 || th <= 0.0 || gx < tx || gy < ty || gx >= tx + tw || gy >= ty + th {
                    continue;
                }
                let sx = (((gx - tx) / tw) * tile.px_width as f64).floor() as i64;
                let sy = (((gy - ty) / th) * tile.px_height as f64).floor() as i64;
                let sx = sx.clamp(0, tile.px_width as i64 - 1);
                let sy = sy.clamp(0, tile.px_height as i64 - 1);
                if let Some(bytes) = tile.bytes() {
                    let idx = (sy as usize * tile.px_width as usize + sx as usize) * 4;
                    if idx + 3 < bytes.len() {
                        out[dst..dst + 4].copy_from_slice(&bytes[idx..idx + 4]);
                        out[dst + 3] = 255;
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                out[dst..dst + 4].copy_from_slice(&[0x20, 0x20, 0x20, 255]);
            }
        }
    }
    if with_annotations {
        let out_ix = rx.round() as i64;
        let out_iy = ry.round() as i64;
        for layer in layers {
            let lx0 = layer.x.round() as i64 - out_ix;
            let ly0 = layer.y.round() as i64 - out_iy;
            for ly in 0..layer.height as i64 {
                let oy = ly0 + ly;
                if oy < 0 || oy >= out_h as i64 {
                    continue;
                }
                for lx in 0..layer.width as i64 {
                    let ox = lx0 + lx;
                    if ox < 0 || ox >= out_w as i64 {
                        continue;
                    }
                    let si = (ly as u32 * layer.width + lx as u32) as usize * 4;
                    let di = (oy as u32 * out_w + ox as u32) as usize * 4;
                    let a = layer.pixels[si + 3] as u32;
                    if a == 0 {
                        continue;
                    }
                    let inv = 255 - a;
                    for c in 0..3 {
                        let s = layer.pixels[si + c] as u32;
                        let d = out[di + c] as u32;
                        out[di + c] = (s + (d * inv + 127) / 255).min(255) as u8;
                    }
                    out[di + 3] = 255;
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_shortcuts_cover_nine_tools() {
        for (key, tool) in [
            ("p", Tool::Pen),
            ("l", Tool::Line),
            ("a", Tool::Arrow),
            ("r", Tool::Rectangle),
            ("e", Tool::Ellipse),
            ("h", Tool::Highlighter),
            ("t", Tool::Text),
            ("m", Tool::Mosaic),
            ("b", Tool::Blur),
        ] {
            assert_eq!(Tool::from_key(key), Some(tool));
        }
        assert_eq!(Tool::from_key("x"), None);
    }

    fn tile(w: u32, h: u32, color: [u8; 4]) -> SourceTile {
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            bytes.extend_from_slice(&color);
        }
        SourceTile {
            rect: (0.0, 0.0, w as f64, h as f64),
            px_width: w,
            px_height: h,
            pixels: TilePixels::Cpu(Arc::new(bytes)),
        }
    }

    #[test]
    fn compose_without_annotations_cropts_source_tile() {
        // BGRA: (0xAA, 0xBB, 0xCC) -> RGB (0xCC, 0xBB, 0xAA)
        let tiles = vec![tile(4, 4, [0xAA, 0xBB, 0xCC, 0xFF])];
        let out = compose_selection(&tiles, (1.0, 1.0, 2.0, 2.0), &[], false).unwrap();
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(&out[0..4], &[0xAA, 0xBB, 0xCC, 0xFF]);
    }

    #[test]
    fn rectangle_layer_draws_outline_and_composites() {
        let mut engine = TextEngine::new();
        let style = Style {
            color: [0xFF, 0x00, 0x00],
            stroke_width: 2.0,
            ..Default::default()
        };
        let mut a = Annotation::new(Tool::Rectangle, (10.0, 10.0), &style);
        a.end = (40.0, 40.0);
        let layer = a.build_layer(&|_, _| [0, 0, 0], &mut engine);
        assert!(layer.width >= 32 && layer.height >= 32);
        // 边线上有红色像素（BGRA 中 R 在偏移 2），中心是透明的
        let mid_row = layer.height / 2;
        let row_start = mid_row as usize * layer.width as usize * 4;
        let edge_has_red = layer.pixels[row_start..row_start + layer.width as usize * 4]
            .chunks_exact(4)
            .any(|px| px[2] > 200 && px[3] > 0);
        assert!(edge_has_red, "edge should have red");
        let center_i =
            (mid_row as usize * layer.width as usize + (layer.width / 2) as usize) * 4;
        assert_eq!(layer.pixels[center_i + 3], 0, "center should be transparent");

        let tiles = vec![tile(64, 64, [0x20, 0x20, 0x20, 0xFF])];
        let out = compose_selection(&tiles, (0.0, 0.0, 64.0, 64.0), &[layer.clone()], true).unwrap();
        // 边线附近被染红
        let mut painted = false;
        for y in 0..64usize {
            for x in 0..64usize {
                let i = (y * 64 + x) * 4;
                if out[i + 2] > 0xC0 && out[i] < 0x40 {
                    painted = true;
                }
            }
        }
        assert!(painted, "composite should contain red pixels");
    }

    #[test]
    fn mosaic_samples_source_block_center() {
        let mut engine = TextEngine::new();
        let style = Style::default();
        let mut a = Annotation::new(Tool::Mosaic, (12.0, 0.0), &style);
        a.end = (24.0, 12.0);
        let layer = a.build_layer(&|x, _| if x < 12.0 { [1, 2, 3] } else { [9, 8, 7] }, &mut engine);
        assert!(layer.pixels[0..4].iter().any(|&v| v != 0));
        // RGB (9,8,7) -> BGRA (7,8,9,255)
        assert_eq!(&layer.pixels[0..3], &[7, 8, 9]);
    }

    #[test]
    fn text_layer_renders_nonempty_pixels() {
        let mut engine = TextEngine::new();
        let style = Style::default();
        let mut a = Annotation::new(Tool::Text, (5.0, 5.0), &style);
        a.text = "A中".to_string();
        let layer = a.build_layer(&|_, _| [0, 0, 0], &mut engine);
        assert!(layer.width > 4 && layer.height > 4);
        assert!(layer.pixels.chunks_exact(4).any(|px| px[3] > 0));
    }

    #[test]
    fn highlighter_is_translucent_and_wider() {
        let style = Style::default();
        let highlighter = Annotation::new(Tool::Highlighter, (0.0, 0.0), &style);
        assert!(highlighter.effective_stroke() >= 20.0);
        assert!(highlighter.alpha() < 1.0);
    }

    #[test]
    fn layer_image_unpremultiplies_translucent_pixels() {
        // 纯红 alpha=0.4 的预乘 BGRA：R=102, A=102
        let premultiplied = [0u8, 0, 102, 102, 10, 20, 30, 0];
        let straight = unpremultiply_bgra(&premultiplied);
        assert_eq!(&straight[0..4], &[0, 0, 255, 102]);
        assert_eq!(&straight[4..8], &[10, 20, 30, 0]);
    }

    #[test]
    fn transform_text_bitmap_rotates_and_flips_exactly() {
        // 2x1: [A][B] 两像素，BGRA 各不同
        let a = [10u8, 0, 0, 255];
        let b = [20u8, 0, 0, 255];
        let src = [a.as_slice(), b.as_slice()].concat();
        // 顺时针 90°：变成 1x2，A 在上 B 在下
        let (out, w, h, ox, oy) = transform_text_bitmap(&src, 2, 1, 90.0, false, false);
        assert_eq!((w, h), (1, 2));
        // 绕中心旋转，层原点偏移保持框中心不变
        assert!((ox - 0.5).abs() < 1e-9 && (oy + 0.5).abs() < 1e-9);
        assert_eq!(&out[0..4], &a);
        assert_eq!(&out[4..8], &b);
        // 180°：B 在左 A 在右
        let (out, w, h, _, _) = transform_text_bitmap(&src, 2, 1, 180.0, false, false);
        assert_eq!((w, h), (2, 1));
        assert_eq!(&out[0..4], &b);
        assert_eq!(&out[4..8], &a);
        // 水平镜像：交换左右
        let (out, w, h, _, _) = transform_text_bitmap(&src, 2, 1, 0.0, true, false);
        assert_eq!((w, h), (2, 1));
        assert_eq!(&out[0..4], &b);
        assert_eq!(&out[4..8], &a);
        // 垂直镜像：1x2 且上下交换
        let (out, w, h, _, _) = transform_text_bitmap(&src, 2, 1, 270.0, false, false);
        assert_eq!((w, h), (1, 2));
        assert_eq!(&out[0..4], &b);
        assert_eq!(&out[4..8], &a);
    }

    #[test]
    fn rotated_text_bounds_and_contains_follow_rotation() {
        let mut engine = TextEngine::new();
        let style = Style::default();
        let mut a = Annotation::new(Tool::Text, (100.0, 100.0), &style);
        a.font_size = 32.0;
        a.text = "AB".to_string();
        let (mw, mh) = engine.measure(&a.text, a.font_size, a.font_family, a.bold, a.italic);
        let center = (a.start.0 + mw / 2.0, a.start.1 + mh / 2.0);
        assert!(a.contains(center, &mut engine));
        a.rotation = 90.0;
        // 中心点始终在旋转后的文字框内
        assert!(a.contains(center, &mut engine));
        // 旋转 90° 后横向超出未旋转框但仍在旋转框内的点
        let far_x = (center.0 + mh * 0.45, center.1);
        assert!(a.contains(far_x, &mut engine));
        let (bx, by, bw, bh) = a.bounds(&mut engine);
        assert!(bx <= far_x.0 && far_x.0 <= bx + bw && by <= far_x.1 && far_x.1 <= by + bh);
    }

    #[test]
    fn polyline_joint_has_no_double_blended_bead() {
        let (w, h) = (40u32, 20u32);
        let color = [0xFF, 0x3B, 0x30];
        let mut single = vec![0u8; (w * h * 4) as usize];
        stroke_segments(
            &mut single,
            w,
            h,
            &[((2.0, 10.0), (38.0, 10.0))],
            8.0,
            color,
            0.4,
        );
        let mut jointed = vec![0u8; (w * h * 4) as usize];
        let segs: Vec<((f64, f64), (f64, f64))> = (0..8)
            .map(|i| {
                let x0 = 2.0 + 36.0 * i as f64 / 8.0;
                let x1 = 2.0 + 36.0 * (i + 1) as f64 / 8.0;
                ((x0, 10.0), (x1, 10.0))
            })
            .collect();
        stroke_segments(&mut jointed, w, h, &segs, 8.0, color, 0.4);
        // 折线内部每个像素与单段笔画完全一致：不会在接缝处叠加出更深的圆点
        for x in 5..35u32 {
            let i = ((10 * w + x) * 4) as usize;
            assert_eq!(single[i + 3], jointed[i + 3], "alpha at x={x}");
            assert_eq!(single[i], jointed[i], "blue at x={x}");
        }
        let center = ((10 * w + 20) * 4) as usize;
        assert_eq!(single[center + 3], (0.4f32 * 255.0).round() as u8);
    }
}
