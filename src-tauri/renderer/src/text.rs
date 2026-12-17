use crate::annotate::FontFamily;

/// 文字测量与栅格化。macOS 走系统 CoreText（离线可编译、自带中文字体回退）；
/// 其他平台暂用估算宽度且不栅格化字形 —— GPUI 覆盖层目前仅 macOS 启用。
pub struct TextEngine;

impl TextEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn measure(
        &mut self,
        text: &str,
        font_size: f32,
        family: FontFamily,
        bold: bool,
        italic: bool,
    ) -> (f64, f64) {
        let line_height = (font_size * 1.25).max(font_size + 2.0);
        let lines: Vec<&str> = text.split('\n').collect();
        #[cfg(target_os = "macos")]
        {
            let mut max_w = 1.0f64;
            for line in &lines {
                let w = mac::line_width(line, font_size, family, bold, italic);
                max_w = max_w.max(w);
            }
            (max_w.ceil() + 2.0, (lines.len() as f32 * line_height).ceil() as f64 + 2.0)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let w = text
                .chars()
                .map(|c| if c.is_ascii() { font_size as f64 * 0.6 } else { font_size as f64 })
                .sum::<f64>()
                .max(1.0);
            let _ = (bold, italic);
            (w.ceil() + 2.0, (lines.len() as f32 * line_height).ceil() as f64 + 2.0)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rasterize(
        &mut self,
        text: &str,
        font_size: f32,
        family: FontFamily,
        bold: bool,
        italic: bool,
        color: [u8; 3],
        opacity: f32,
    ) -> (u32, u32, Vec<u8>) {
        let (w, h) = self.measure(text, font_size, family, bold, italic);
        let w = (w.ceil() as u32).max(1);
        let h = (h.ceil() as u32).max(1);
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        #[cfg(target_os = "macos")]
        {
            mac::draw_text(
                &mut pixels,
                w,
                h,
                text,
                font_size,
                family,
                bold,
                italic,
                color,
                opacity,
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (color, opacity);
        }
        (w, h, pixels)
    }
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use crate::annotate::FontFamily;
    use std::ffi::c_void;

    type CFTypeRef = *const c_void;

    #[repr(C)]
    struct CGAffineTransform {
        a: f64,
        b: f64,
        c: f64,
        d: f64,
        tx: f64,
        ty: f64,
    }

    #[repr(C)]
    struct CGRect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCharacters(
            alloc: CFTypeRef,
            chars: *const u16,
            num_chars: isize,
        ) -> CFTypeRef;
        fn CFDictionaryCreate(
            alloc: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFTypeRef;
        fn CFAttributedStringCreate(
            alloc: CFTypeRef,
            string: CFTypeRef,
            attributes: CFTypeRef,
        ) -> CFTypeRef;
        fn CFRelease(cf: CFTypeRef);
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
    }

    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontCreateUIFontForLanguage(ui_type: u32, size: f64, language: CFTypeRef) -> CFTypeRef;
        fn CTFontCreateCopyWithSymbolicTraits(
            font: CFTypeRef,
            size: f64,
            matrix: *const c_void,
            sym_trait_value: u32,
            sym_trait_mask: u32,
        ) -> CFTypeRef;
        fn CTFontCreateWithName(name: CFTypeRef, size: f64, matrix: *const c_void) -> CFTypeRef;
        fn CTLineCreateWithAttributedString(attr: CFTypeRef) -> CFTypeRef;
        fn CTLineGetTypographicBounds(
            line: CFTypeRef,
            ascent: *mut f64,
            descent: *mut f64,
            leading: *mut f64,
        ) -> f64;
        fn CTLineDraw(line: CFTypeRef, ctx: *mut c_void);
        static kCTFontAttributeName: CFTypeRef;
        static kCTForegroundColorAttributeName: CFTypeRef;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> CFTypeRef;
        fn CGColorSpaceRelease(space: CFTypeRef);
        fn CGColorCreate(space: CFTypeRef, components: *const f64) -> CFTypeRef;
        fn CGColorRelease(color: CFTypeRef);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CFTypeRef,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextRelease(ctx: *mut c_void);
        fn CGContextSetTextMatrix(ctx: *mut c_void, transform: CGAffineTransform);
        fn CGContextTranslateCTM(ctx: *mut c_void, tx: f64, ty: f64);
        fn CGContextScaleCTM(ctx: *mut c_void, sx: f64, sy: f64);
        fn CGContextSetTextPosition(ctx: *mut c_void, x: f64, y: f64);
        fn CGContextClearRect(ctx: *mut c_void, rect: CGRect);
    }

    fn cf_string(text: &str) -> CFTypeRef {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: 传入的指针与长度在调用期间有效；返回对象由调用方释放
        unsafe { CFStringCreateWithCharacters(std::ptr::null(), utf16.as_ptr(), utf16.len() as isize) }
    }

    /// 创建一个带颜色、字体的 CTLine；返回 (line, ascent)，调用方负责释放 line
    #[allow(clippy::too_many_arguments)]
    fn make_line(
        text: &str,
        font_size: f32,
        family: FontFamily,
        bold: bool,
        italic: bool,
        color: [u8; 3],
        opacity: f32,
    ) -> (CFTypeRef, f64) {
        // SAFETY: 以下 CoreText/CoreFoundation 对象按 Core Foundation 所有权规则创建、使用并释放；
        // 指针均为系统 API 要求的有效对象或空指针（默认值）。
        unsafe {
            let ui_type = match family {
                FontFamily::Sans => 2,    // kCTFontUIFontSystem
                FontFamily::Serif => 2,
                FontFamily::Mono => 2,
            };
            let base = CTFontCreateUIFontForLanguage(ui_type, font_size as f64, std::ptr::null());
            let mut traits = 0u32;
            if italic {
                traits |= 1 << 0;
            }
            if bold {
                traits |= 1 << 1;
            }
            let font = if traits != 0 {
                let styled =
                    CTFontCreateCopyWithSymbolicTraits(base, font_size as f64, std::ptr::null(), traits, traits);
                CFRelease(base);
                styled
            } else {
                base
            };
            let space = CGColorSpaceCreateDeviceRGB();
            let components = [
                color[0] as f64 / 255.0,
                color[1] as f64 / 255.0,
                color[2] as f64 / 255.0,
                opacity.clamp(0.0, 1.0) as f64,
            ];
            let cg_color = CGColorCreate(space, components.as_ptr());
            CGColorSpaceRelease(space);

            let string = cf_string(text);
            let keys = [kCTFontAttributeName, kCTForegroundColorAttributeName];
            let values = [font as *const c_void, cg_color as *const c_void];
            let attrs = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                2,
                &kCFTypeDictionaryKeyCallBacks as *const c_void,
                &kCFTypeDictionaryValueCallBacks as *const c_void,
            );
            let attr_string = CFAttributedStringCreate(std::ptr::null(), string, attrs);
            let line = CTLineCreateWithAttributedString(attr_string);
            CFRelease(attr_string);
            CFRelease(attrs);
            CFRelease(string);
            CFRelease(cg_color);
            CFRelease(font);
            let mut ascent = 0.0f64;
            CTLineGetTypographicBounds(line, &mut ascent, std::ptr::null_mut(), std::ptr::null_mut());
            (line, ascent)
        }
    }

    pub fn line_width(
        line: &str,
        font_size: f32,
        family: FontFamily,
        bold: bool,
        italic: bool,
    ) -> f64 {
        // SAFETY: make_line 返回有效 CTLine，使用后 CFRelease 释放
        unsafe {
            let (ct_line, _) = make_line(line, font_size, family, bold, italic, [0, 0, 0], 1.0);
            let width = CTLineGetTypographicBounds(
                ct_line,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            CFRelease(ct_line);
            width
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        pixels: &mut [u8],
        width: u32,
        height: u32,
        text: &str,
        font_size: f32,
        family: FontFamily,
        bold: bool,
        italic: bool,
        color: [u8; 3],
        opacity: f32,
    ) {
        // SAFETY: pixels 长度已由调用方按 width*height*4 分配；位图上下文直接写入该缓冲且不接管所有权；
        // 每次绘制使用的 CG/CT 对象都在本函数内释放。
        unsafe {
            let space = CGColorSpaceCreateDeviceRGB();
            // kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little：预乘 BGRA，与图层格式一致
            let bitmap_info = 2u32 | (2u32 << 12);
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr() as *mut c_void,
                width as usize,
                height as usize,
                8,
                width as usize * 4,
                space,
                bitmap_info,
            );
            CGColorSpaceRelease(space);
            if ctx.is_null() {
                return;
            }
            CGContextClearRect(
                ctx,
                CGRect {
                    x: 0.0,
                    y: 0.0,
                    width: width as f64,
                    height: height as f64,
                },
            );
            // 翻转为左上原点、y 向下，与标注坐标一致
            CGContextTranslateCTM(ctx, 0.0, height as f64);
            CGContextScaleCTM(ctx, 1.0, -1.0);
            // 上下文已翻转为 y 向下；文本矩阵再把 y 翻一次，字形才正立且从基线向上展开
            CGContextSetTextMatrix(
                ctx,
                CGAffineTransform {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: -1.0,
                    tx: 0.0,
                    ty: 0.0,
                },
            );
            let line_height = (font_size * 1.25).max(font_size + 2.0) as f64;
            // 所有行共用同一条基线度量（取代表字符的 ascent），避免中英文/emoji
            // 回退字体 ascent 不同导致同一文本块内每行基线高低不一
            let (reference_line, reference_ascent) =
                make_line("国Mg", font_size, family, bold, italic, color, opacity);
            CFRelease(reference_line);
            for (i, line_text) in text.split('\n').enumerate() {
                let (line, _ascent) =
                    make_line(line_text, font_size, family, bold, italic, color, opacity);
                let baseline = i as f64 * line_height + reference_ascent + 1.0;
                CGContextSetTextPosition(ctx, 1.0, baseline);
                CTLineDraw(line, ctx);
                CFRelease(line);
            }
            CGContextRelease(ctx);
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn ink_bounds(text: &str, font_size: f32) -> (u32, u32, u32, u32, u32, u32) {
        let mut engine = TextEngine::new();
        let (w, h, pixels) =
            engine.rasterize(text, font_size, FontFamily::Sans, false, false, [0, 0, 0], 1.0);
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0, 0);
        let mut any = false;
        for y in 0..h {
            for x in 0..w {
                if pixels[((y * w + x) * 4 + 3) as usize] > 0 {
                    any = true;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!(any, "文字没有像素输出");
        (w, h, min_x, min_y, max_x, max_y)
    }

    #[test]
    fn glyph_is_upright_and_not_clipped() {
        // "F" 正立时顶部横笔更宽、底部只剩竖笔；被翻转或裁切都会破坏这个特征
        let (w, h, x0, y0, x1, y1) = ink_bounds("F", 32.0);
        assert!(y0 >= 1, "顶部不应紧贴边界: y0={y0}");
        assert!(y1 + 1 < h, "底部被裁切: y1={y1} h={h}");
        assert!(x0 >= 1 && x1 + 1 < w, "左右被裁切: x0={x0} x1={x1} w={w}");
        let row_width = |y: u32| -> u32 {
            let mut engine = TextEngine::new();
            let (ww, _hh, pixels) =
                engine.rasterize("F", 32.0, FontFamily::Sans, false, false, [0, 0, 0], 1.0);
            (0..ww)
                .filter(|&x| pixels[((y * ww + x) * 4 + 3) as usize] > 0)
                .count() as u32
        };
        let top_w = row_width(y0 + 2);
        let bottom_w = row_width(y1 - 2);
        assert!(top_w > bottom_w, "字形应正立: top_w={top_w} bottom_w={bottom_w}");
    }

    #[test]
    fn chinese_and_multiline_fit_inside_layer() {
        for text in ["截", "你好Ag", "1\n2\n3", "中文English😀"] {
            let (w, h, x0, y0, x1, y1) = ink_bounds(text, 32.0);
            assert!(x0 >= 1 && x1 + 1 < w, "{text:?} 横向裁切 x={x0}..{x1} w={w}");
            assert!(y0 >= 1 && y1 + 1 < h, "{text:?} 纵向裁切 y={y0}..{y1} h={h}");
        }
    }
}
