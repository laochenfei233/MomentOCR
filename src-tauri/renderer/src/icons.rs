use gpui::{prelude::*, px, svg, Rgba, Svg};

macro_rules! icon {
    ($name:ident, $body:literal) => {
        pub const $name: &str = concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            r#"</svg>"#
        );
    };
}

icon!(PEN, r#"<path d="M17 3a2.828 2.828 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5L17 3z"/>"#);
icon!(LINE, r#"<line x1="5" y1="19" x2="19" y2="5"/>"#);
icon!(ARROW, r#"<line x1="5" y1="12" x2="19" y2="12"/><polyline points="12 5 19 12 12 19"/>"#);
icon!(RECT, r#"<rect x="3" y="6" width="18" height="12" rx="1.5"/>"#);
icon!(ELLIPSE, r#"<ellipse cx="12" cy="12" rx="9" ry="7"/>"#);
icon!(HIGHLIGHTER, r#"<path d="m9 11-6 6v3h9l3-3"/><path d="m22 12-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L14 4l8 8Z"/>"#);
icon!(TEXT, r#"<polyline points="4 7 4 4 20 4 20 7"/><line x1="9" y1="20" x2="15" y2="20"/><line x1="12" y1="4" x2="12" y2="20"/>"#);
icon!(MOSAIC, r#"<rect x="3" y="3" width="18" height="18" rx="2"/><line x1="9" y1="3" x2="9" y2="21"/><line x1="15" y1="3" x2="15" y2="21"/><line x1="3" y1="9" x2="21" y2="9"/><line x1="3" y1="15" x2="21" y2="15"/>"#);
icon!(BLUR, r#"<path d="M12 2.69l5.66 5.66a8 8 0 1 1-11.31 0z"/>"#);
icon!(SAVE, r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/>"#);
icon!(COPY, r#"<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>"#);
icon!(PIN, r#"<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7h1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4h1z"/>"#);
icon!(SCAN_TEXT, r#"<path d="M3 7V5a2 2 0 0 1 2-2h2"/><path d="M17 3h2a2 2 0 0 1 2 2v2"/><path d="M21 17v2a2 2 0 0 1-2 2h-2"/><path d="M7 21H5a2 2 0 0 1-2-2v-2"/><line x1="8" y1="8" x2="16" y2="8"/><line x1="8" y1="12" x2="16" y2="12"/><line x1="8" y1="16" x2="13" y2="16"/>"#);
icon!(X, r#"<line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>"#);
icon!(ROTATE_CCW, r#"<polyline points="1 4 1 10 7 10"/><path d="M3.51 15a9 9 0 1 0 2.13-9.36L1 10"/>"#);
icon!(ROTATE_CW, r#"<polyline points="23 4 23 10 17 10"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/>"#);
icon!(FLIP_H, r#"<path d="M12 3v18" stroke-dasharray="2 3"/><path d="M8 8l-4 4 4 4"/><path d="M16 8l4 4-4 4"/>"#);
icon!(FLIP_V, r#"<path d="M3 12h18" stroke-dasharray="2 3"/><path d="M8 8l4-4 4 4"/><path d="M8 16l4 4 4-4"/>"#);
icon!(THROUGH, r#"<path d="M4 4l7.07 16.97 2.51-7.39 7.39-2.51L4 4z"/><line x1="15" y1="15" x2="21" y2="21"/>"#);
icon!(PIPETTE, r#"<path d="m2 22 1-1h3l9-9"/><path d="M3 21v-3l9-9"/><path d="m15 6 3.4-3.4a2.1 2.1 0 1 1 3 3L18 9l.4.4a2.1 2.1 0 1 1-3 3l-3.8-3.8a2.1 2.1 0 1 1 3-3l.4.4Z"/>"#);
icon!(UNDO, r#"<polyline points="9 14 4 9 9 4"/><path d="M20 20v-7a4 4 0 0 0-4-4H4"/>"#);
icon!(REDO, r#"<polyline points="15 14 20 9 15 4"/><path d="M4 20v-7a4 4 0 0 1 4-4h12"/>"#);
icon!(CHECK, r#"<polyline points="20 6 9 17 4 12"/>"#);
icon!(STYLE, r#"<line x1="4" y1="21" x2="4" y2="14"/><line x1="4" y1="10" x2="4" y2="3"/><line x1="12" y1="21" x2="12" y2="12"/><line x1="12" y1="8" x2="12" y2="3"/><line x1="20" y1="21" x2="20" y2="16"/><line x1="20" y1="12" x2="20" y2="3"/><line x1="1" y1="14" x2="7" y2="14"/><line x1="9" y1="8" x2="15" y2="8"/><line x1="17" y1="16" x2="23" y2="16"/>"#);
icon!(LONG_SCREENSHOT, r#"<path d="M5 10V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v5"/><line x1="5" y1="14" x2="5" y2="17"/><line x1="19" y1="14" x2="19" y2="17"/><polyline points="9 11 12 14 15 11"/><polyline points="9 17 12 20 15 17"/>"#);
icon!(PLAY, r#"<polygon points="6 4 20 12 6 20 6 4"/>"#);
icon!(PAUSE, r#"<rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/>"#);
icon!(CAMERA, r#"<path d="M23 19a2 2 0 01-2 2H3a2 2 0 01-2-2V8a2 2 0 012-2h4l2-3h6l2 3h4a2 2 0 012 2z"/><circle cx="12" cy="13" r="4"/>"#);
icon!(FOLDER, r#"<path d="M22 19a2 2 0 01-2 2H4a2 2 0 01-2-2V5a2 2 0 012-2h5l2 3h9a2 2 0 012 2z"/>"#);
icon!(IMAGE, r#"<rect x="3" y="3" width="18" height="18" rx="2" ry="2"/><circle cx="8.5" cy="8.5" r="1.5"/><polyline points="21 15 16 10 5 21"/>"#);
icon!(TRANSLATE, r#"<path d="M5 8l6 6"/><path d="M4 14l6-6 2-3"/><path d="M2 5h12"/><path d="M7 2v3"/><path d="M22 22l-5-10-5 10"/><path d="M14 18h6"/>"#);
icon!(SETTINGS_GEAR, r#"<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 00.33 1.82l.06.06a2 2 0 010 2.83 2 2 0 01-2.83 0l-.06-.06a1.65 1.65 0 00-1.82-.33 1.65 1.65 0 00-1 1.51V21a2 2 0 01-2 2 2 2 0 01-2-2v-.09A1.65 1.65 0 009 19.4a1.65 1.65 0 00-1.82.33l-.06.06a2 2 0 01-2.83 0 2 2 0 010-2.83l.06-.06a1.65 1.65 0 00.33-1.82 1.65 1.65 0 00-1.51-1H3a2 2 0 01-2-2 2 2 0 012-2h.09A1.65 1.65 0 004.6 9a1.65 1.65 0 00-.33-1.82l-.06-.06a2 2 0 010-2.83 2 2 0 012.83 0l.06.06a1.65 1.65 0 001.82.33H9a1.65 1.65 0 001-1.51V3a2 2 0 012-2 2 2 0 012 2v.09a1.65 1.65 0 001 1.51 1.65 1.65 0 001.82-.33l.06-.06a2 2 0 012.83 0 2 2 0 010 2.83l-.06.06a1.65 1.65 0 00-.33 1.82V9a1.65 1.65 0 001.51 1H21a2 2 0 012 2 2 2 0 01-2 2h-.09a1.65 1.65 0 00-1.51 1z"/>"#);
icon!(UPLOAD, r#"<path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/>"#);

pub fn icon_bytes(name: &str) -> &'static [u8] {
    let s = match name {
        "pen" => PEN,
        "line" => LINE,
        "arrow" => ARROW,
        "rect" => RECT,
        "ellipse" => ELLIPSE,
        "highlighter" => HIGHLIGHTER,
        "text" => TEXT,
        "mosaic" => MOSAIC,
        "blur" => BLUR,
        "save" => SAVE,
        "copy" => COPY,
        "pin" => PIN,
        "scan_text" => SCAN_TEXT,
        "x" => X,
        "rotate_ccw" => ROTATE_CCW,
        "rotate_cw" => ROTATE_CW,
        "flip_h" => FLIP_H,
        "flip_v" => FLIP_V,
        "through" => THROUGH,
        "pipette" => PIPETTE,
        "undo" => UNDO,
        "redo" => REDO,
        "check" => CHECK,
        "style" => STYLE,
        "long_screenshot" => LONG_SCREENSHOT,
        "play" => PLAY,
        "pause" => PAUSE,
        "camera" => CAMERA,
        "folder" => FOLDER,
        "image" => IMAGE,
        "translate" => TRANSLATE,
        "settings" => SETTINGS_GEAR,
        "upload" => UPLOAD,
        _ => X,
    };
    s.as_bytes()
}

pub fn icon(name: &str, size: f32, color: Rgba) -> Svg {
    svg().data(icon_bytes(name)).size(px(size)).text_color(color)
}

pub fn tool_icon_name(tool: crate::annotate::Tool) -> &'static str {
    match tool {
        crate::annotate::Tool::Pen => "pen",
        crate::annotate::Tool::Line => "line",
        crate::annotate::Tool::Arrow => "arrow",
        crate::annotate::Tool::Rectangle => "rect",
        crate::annotate::Tool::Ellipse => "ellipse",
        crate::annotate::Tool::Highlighter => "highlighter",
        crate::annotate::Tool::Text => "text",
        crate::annotate::Tool::Mosaic => "mosaic",
        crate::annotate::Tool::Blur => "blur",
    }
}
