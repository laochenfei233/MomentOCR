//! 跨平台原生窗口句柄与窗口属性操作（GPUI 渲染器内部使用）。
//! macOS 走 AppKit，Windows 走 Win32/DWM，Linux 走 X11（EWMH / XFixes / 扩展属性）。

#![allow(dead_code)]

use gpui::Window;

#[cfg(target_os = "macos")]
pub type NativeWindow = *mut objc2::runtime::AnyObject;
#[cfg(target_os = "windows")]
pub type NativeWindow = usize;
#[cfg(target_os = "linux")]
pub type NativeWindow = u64;

pub fn from_window(window: &Window) -> Option<NativeWindow> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(appkit) => {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;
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
        #[cfg(target_os = "windows")]
        RawWindowHandle::Win32(win) => Some(win.hwnd.get() as usize),
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xlib(xlib) => Some(xlib.window as u64),
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xcb(xcb) => Some(xcb.window.get() as u64),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::ffi::c_void;

    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
        fn SetWindowPos(
            hwnd: *mut c_void,
            insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetWindowLongPtrW(hwnd: *mut c_void, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: *mut c_void, index: i32, val: isize) -> isize;
        fn SetLayeredWindowAttributes(hwnd: *mut c_void, key: u32, alpha: u8, flags: u32) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn GetWindowRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
        fn GetClientRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
        fn ClientToScreen(hwnd: *mut c_void, point: *mut Point) -> i32;
        fn SetWindowDisplayAffinity(hwnd: *mut c_void, affinity: u32) -> i32;
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attr: u32,
            pv: *const c_void,
            cb: u32,
        ) -> i32;
        fn DwmFlush() -> i32;
    }

    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const DWMWA_CLOAK: u32 = 13;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TRANSPARENT: isize = 0x0000_0020;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const WS_EX_APPWINDOW: isize = 0x0004_0000;
    const WS_EX_LAYERED: isize = 0x0008_0000;
    const WS_EX_NOACTIVATE: isize = 0x0800_0000;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    const LWA_ALPHA: u32 = 0x0002;
    const HWND_TOPMOST: isize = -1;
    const HWND_NOTOPMOST: isize = -2;
    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

    fn hwnd(ptr: usize) -> *mut c_void {
        ptr as *mut c_void
    }
    fn set_cloak(h: *mut c_void, cloaked: bool) {
        let val: i32 = if cloaked { 1 } else { 0 };
        // SAFETY: h 来自当前进程存活窗口
        unsafe {
            let _ = DwmSetWindowAttribute(
                h,
                DWMWA_CLOAK,
                &val as *const i32 as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
    fn get_ex_style(h: *mut c_void) -> isize {
        // SAFETY: h 来自当前进程存活窗口
        unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) }
    }
    fn set_ex_style(h: *mut c_void, style: isize) {
        // SAFETY: h 来自当前进程存活窗口
        unsafe {
            SetWindowLongPtrW(h, GWL_EXSTYLE, style);
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    pub fn hide(ptr: usize) {
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            let _ = ShowWindow(hwnd(ptr), SW_HIDE);
        }
    }
    pub fn hide_for_capture(ptr: usize) {
        let h = hwnd(ptr);
        set_cloak(h, true);
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            let _ = DwmFlush();
            let _ = ShowWindow(h, SW_HIDE);
            let _ = DwmFlush();
        }
    }
    pub fn restore(ptr: usize) {
        let h = hwnd(ptr);
        set_cloak(h, false);
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
            let _ = DwmFlush();
        }
    }
    pub fn set_topmost(ptr: usize, topmost: bool) {
        let after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST } as *mut c_void;
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            SetWindowPos(
                hwnd(ptr),
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    pub fn set_ignores_mouse(ptr: usize, ignore: bool) {
        let h = hwnd(ptr);
        let mut style = get_ex_style(h);
        style |= WS_EX_LAYERED;
        if ignore {
            style |= WS_EX_TRANSPARENT;
        } else {
            style &= !WS_EX_TRANSPARENT;
        }
        set_ex_style(h, style);
    }
    pub fn set_alpha(ptr: usize, opacity: f64) {
        let h = hwnd(ptr);
        let style = get_ex_style(h);
        if style & WS_EX_LAYERED == 0 {
            set_ex_style(h, style | WS_EX_LAYERED);
        }
        let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            let _ = SetLayeredWindowAttributes(h, 0, a, LWA_ALPHA);
        }
    }
    pub fn set_visible(ptr: usize, visible: bool, topmost: bool) {
        if visible {
            // SAFETY: ptr 来自当前进程存活窗口
            unsafe {
                let _ = ShowWindow(hwnd(ptr), SW_SHOW);
            }
            set_topmost(ptr, topmost);
        } else {
            hide(ptr);
        }
    }
    pub fn configure_pin(ptr: usize, topmost: bool) {
        let h = hwnd(ptr);
        let style = get_ex_style(h);
        set_ex_style(h, (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW);
        set_topmost(ptr, topmost);
    }
    pub fn set_frame(ptr: usize, x: i32, y: i32, width: u32, height: u32) {
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            SetWindowPos(
                hwnd(ptr),
                std::ptr::null_mut(),
                x,
                y,
                width as i32,
                height as i32,
                SWP_NOACTIVATE,
            );
        }
    }
    pub fn cursor_pos() -> Option<(i32, i32)> {
        let mut p = Point { x: 0, y: 0 };
        // SAFETY: p 是有效的可写指针
        if unsafe { GetCursorPos(&mut p) } != 0 {
            Some((p.x, p.y))
        } else {
            None
        }
    }
    pub fn window_origin(ptr: usize) -> Option<(i32, i32)> {
        let mut r = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: ptr 来自当前进程存活窗口，r 是有效的可写指针
        if unsafe { GetWindowRect(hwnd(ptr), &mut r) } != 0 {
            Some((r.left, r.top))
        } else {
            None
        }
    }
    pub fn move_to(ptr: usize, x: i32, y: i32) {
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            SetWindowPos(
                hwnd(ptr),
                std::ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    /// 按「客户区物理矩形」精确摆位：补偿 GPUI 对 Windows 隐形边框上下偏移的误判
    pub fn set_client_frame(ptr: usize, x: i32, y: i32, width: u32, height: u32) {
        let h = hwnd(ptr);
        let mut wr = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        let mut cr = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        let mut pt = Point { x: 0, y: 0 };
        // SAFETY: ptr 来自当前进程存活窗口，输出结构均为有效可写指针
        unsafe {
            if GetWindowRect(h, &mut wr) == 0
                || GetClientRect(h, &mut cr) == 0
                || ClientToScreen(h, &mut pt) == 0
            {
                return;
            }
            let left_inset = pt.x - wr.left;
            let top_inset = pt.y - wr.top;
            let right_inset = wr.right - (pt.x + (cr.right - cr.left));
            let bottom_inset = wr.bottom - (pt.y + (cr.bottom - cr.top));
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                x - left_inset,
                y - top_inset,
                width as i32 + left_inset + right_inset,
                height as i32 + top_inset + bottom_inset,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    pub fn exclude_from_capture(ptr: usize) {
        // SAFETY: ptr 来自当前进程存活窗口；旧系统不支持时返回失败但无副作用
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd(ptr), WDA_EXCLUDEFROMCAPTURE);
        }
    }
    pub fn configure_overlay_frame(ptr: usize) {
        let h = hwnd(ptr);
        let style = get_ex_style(h);
        set_ex_style(
            h,
            (style | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED) & !WS_EX_APPWINDOW,
        );
        set_ignores_mouse(ptr, true);
        set_topmost(ptr, true);
        // SAFETY: ptr 来自当前进程存活窗口；系统不支持时返回失败但不影响显示
        unsafe {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(h, SW_SHOW);
        }
    }
    pub fn configure_overlay_hud(ptr: usize) {
        let h = hwnd(ptr);
        let style = get_ex_style(h);
        set_ex_style(h, (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW);
        set_topmost(ptr, true);
        // SAFETY: ptr 来自当前进程存活窗口；系统不支持时返回失败但不影响显示
        unsafe {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(h, SW_SHOW);
        }
    }
    pub fn set_overlay_visible(ptr: usize, visible: bool) {
        // SAFETY: ptr 来自当前进程存活窗口
        unsafe {
            let _ = ShowWindow(hwnd(ptr), if visible { SW_SHOW } else { SW_HIDE });
        }
    }
}

#[cfg(target_os = "linux")]
mod x11 {
    use x11rb::connection::Connection;
    use x11rb::protocol::shape::SK;
    use x11rb::protocol::xfixes::ConnectionExt as XfixesExt;
    use x11rb::protocol::xproto::{
        self, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask,
        InputFocus, PropMode,
    };
    use x11rb::CURRENT_TIME;

    pub fn with_window(id: u64, f: impl FnOnce(&x11rb::rust_connection::RustConnection, u32)) {
        if id == 0 {
            return;
        }
        if let Ok((conn, _)) = x11rb::connect(None) {
            f(&conn, id as u32);
            let _ = conn.flush();
        }
    }

    fn atom(conn: &impl Connection, name: &[u8]) -> u32 {
        conn.intern_atom(false, name)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
            .unwrap_or(0)
    }

    fn set_wm_state(
        conn: &impl Connection,
        win: u32,
        above: bool,
        skip_taskbar: bool,
    ) {
        let root = conn
            .setup()
            .roots
            .first()
            .map(|s| s.root)
            .unwrap_or(0);
        let state = atom(conn, b"_NET_WM_STATE");
        let above_atom = atom(conn, b"_NET_WM_STATE_ABOVE");
        let skip_atom = atom(conn, b"_NET_WM_STATE_SKIP_TASKBAR");
        if state == 0 || root == 0 {
            return;
        }
        let action = |present: bool| -> u32 {
            if present {
                1 // _NET_WM_STATE_ADD
            } else {
                0 // _NET_WM_STATE_REMOVE
            }
        };
        let event = ClientMessageEvent::new(
            32,
            win,
            state,
            [action(above), above_atom, 0, 1, 0],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = xproto::send_event(conn, false, root, mask, event);
        if skip_taskbar {
            let event = ClientMessageEvent::new(
                32,
                win,
                state,
                [1, skip_atom, 0, 1, 0],
            );
            let _ = xproto::send_event(conn, false, root, mask, event);
        }
    }

    pub fn hide(ptr: u64) {
        with_window(ptr, |conn, win| {
            let _ = conn.unmap_window(win);
        });
    }
    pub fn hide_for_capture(ptr: u64) {
        with_window(ptr, |conn, win| {
            let _ = conn.unmap_window(win);
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    pub fn restore(ptr: u64) {
        with_window(ptr, |conn, win| {
            let _ = conn.map_window(win);
            let _ = conn.set_input_focus(InputFocus::POINTER_ROOT, win, CURRENT_TIME);
        });
    }
    pub fn set_topmost(ptr: u64, topmost: bool) {
        with_window(ptr, |conn, win| {
            set_wm_state(conn, win, topmost, false);
        });
    }
    pub fn set_ignores_mouse(ptr: u64, ignore: bool) {
        with_window(ptr, |conn, win| {
            let _ = conn.xfixes_query_version(5, 0);
            if ignore {
                if let Ok(region) = conn.generate_id() {
                    let _ = conn.xfixes_create_region(region, &[]);
                    let _ = conn.xfixes_set_window_shape_region(win, SK::INPUT, 0, 0, region);
                    let _ = conn.xfixes_destroy_region(region);
                }
            } else {
                let _ = conn.xfixes_set_window_shape_region(win, SK::INPUT, 0, 0, 0u32);
            }
        });
    }
    pub fn set_alpha(ptr: u64, opacity: f64) {
        let value = (opacity.clamp(0.0, 1.0) * u32::MAX as f64).round() as u32;
        with_window(ptr, |conn, win| {
            let atom = atom(conn, b"_NET_WM_WINDOW_OPACITY");
            if atom != 0 {
                let _ = conn.change_property32(
                    PropMode::REPLACE,
                    win,
                    atom,
                    AtomEnum::CARDINAL,
                    &[value],
                );
            }
        });
    }
    pub fn set_visible(ptr: u64, visible: bool, topmost: bool) {
        with_window(ptr, |conn, win| {
            if visible {
                let _ = conn.map_window(win);
                if topmost {
                    set_wm_state(conn, win, true, false);
                }
                let _ = conn.set_input_focus(InputFocus::POINTER_ROOT, win, CURRENT_TIME);
            } else {
                let _ = conn.unmap_window(win);
            }
        });
    }
    pub fn configure_pin(ptr: u64, topmost: bool) {
        with_window(ptr, |conn, win| {
            set_wm_state(conn, win, topmost, true);
        });
    }
    pub fn set_frame(ptr: u64, x: i32, y: i32, width: u32, height: u32) {
        with_window(ptr, |conn, win| {
            let aux = ConfigureWindowAux::new()
                .x(x)
                .y(y)
                .width(width)
                .height(height);
            let _ = conn.configure_window(win, &aux);
        });
    }
    pub fn configure_overlay_frame(ptr: u64) {
        with_window(ptr, |conn, win| {
            set_wm_state(conn, win, true, true);
            let _ = conn.map_window(win);
        });
        set_ignores_mouse(ptr, true);
    }
    pub fn configure_overlay_hud(ptr: u64) {
        with_window(ptr, |conn, win| {
            set_wm_state(conn, win, true, true);
            let _ = conn.map_window(win);
            let _ = conn.set_input_focus(InputFocus::POINTER_ROOT, win, CURRENT_TIME);
        });
    }
    pub fn set_overlay_visible(ptr: u64, visible: bool) {
        with_window(ptr, |conn, win| {
            if visible {
                let _ = conn.map_window(win);
                let _ = conn.set_input_focus(InputFocus::POINTER_ROOT, win, CURRENT_TIME);
            } else {
                let _ = conn.unmap_window(win);
            }
        });
    }
}

pub fn configure_main(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::{AnyObject, Bool};
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setLevel: 0i64];
            let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![ptr, setOpaque: Bool::YES];
            let _: () = msg_send![ptr, setHasShadow: Bool::YES];
            let _: () = msg_send![ptr, setSharingType: 1usize];
            let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = ptr;
}

pub fn hide(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win::hide(ptr);
    #[cfg(target_os = "linux")]
    x11::hide(ptr);
}

pub fn hide_for_capture(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setSharingType: 0usize];
            let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win::hide_for_capture(ptr);
    #[cfg(target_os = "linux")]
    x11::hide_for_capture(ptr);
}

pub fn set_sharing(ptr: NativeWindow, readonly: bool) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let sharing = if readonly { 1usize } else { 0usize };
            let _: () = msg_send![ptr, setSharingType: sharing];
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (ptr, readonly);
}

pub fn restore(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setSharingType: 1usize];
            let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win::restore(ptr);
    #[cfg(target_os = "linux")]
    x11::restore(ptr);
}

pub fn set_topmost(ptr: NativeWindow, topmost: bool) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let level = if topmost { 3i64 } else { 0i64 };
            let _: () = msg_send![ptr, setLevel: level];
        }
    }
    #[cfg(target_os = "windows")]
    win::set_topmost(ptr, topmost);
    #[cfg(target_os = "linux")]
    x11::set_topmost(ptr, topmost);
}

pub fn set_ignores_mouse(ptr: NativeWindow, ignore: bool) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::Bool;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setIgnoresMouseEvents: Bool::new(ignore)];
        }
    }
    #[cfg(target_os = "windows")]
    win::set_ignores_mouse(ptr, ignore);
    #[cfg(target_os = "linux")]
    x11::set_ignores_mouse(ptr, ignore);
}

pub fn set_alpha(ptr: NativeWindow, opacity: f64) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setAlphaValue: opacity as f64];
        }
    }
    #[cfg(target_os = "windows")]
    win::set_alpha(ptr, opacity);
    #[cfg(target_os = "linux")]
    x11::set_alpha(ptr, opacity);
}

pub fn set_visible(ptr: NativeWindow, visible: bool, topmost: bool) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            if visible {
                let level = if topmost { 3i64 } else { 0i64 };
                let _: () = msg_send![ptr, setLevel: level];
                let _: () =
                    msg_send![ptr, orderFront: std::ptr::null_mut::<AnyObject>()];
            } else {
                let _: () =
                    msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
            }
        }
    }
    #[cfg(target_os = "windows")]
    win::set_visible(ptr, visible, topmost);
    #[cfg(target_os = "linux")]
    x11::set_visible(ptr, visible, topmost);
}

pub fn configure_pin(ptr: NativeWindow, topmost: bool) {
    #[cfg(target_os = "windows")]
    win::configure_pin(ptr, topmost);
    #[cfg(target_os = "linux")]
    x11::configure_pin(ptr, topmost);
    #[cfg(target_os = "macos")]
    let _ = (ptr, topmost);
}

pub fn set_frame(ptr: NativeWindow, x: i32, y: i32, width: u32, height: u32) {
    #[cfg(target_os = "windows")]
    win::set_frame(ptr, x, y, width, height);
    #[cfg(target_os = "linux")]
    x11::set_frame(ptr, x, y, width, height);
    #[cfg(target_os = "macos")]
    let _ = (ptr, x, y, width, height);
}

/// 按客户区物理像素矩形精确摆位（仅 Windows 需要补偿 GPUI 边框偏移）
pub fn set_client_frame(ptr: NativeWindow, x: i32, y: i32, width: u32, height: u32) {
    #[cfg(target_os = "windows")]
    win::set_client_frame(ptr, x, y, width, height);
    #[cfg(not(target_os = "windows"))]
    let _ = (ptr, x, y, width, height);
}

/// 让窗口不进入抓屏（Windows WDA_EXCLUDEFROMCAPTURE），其他平台无操作
pub fn exclude_from_capture(ptr: NativeWindow) {
    #[cfg(target_os = "windows")]
    win::exclude_from_capture(ptr);
    #[cfg(not(target_os = "windows"))]
    let _ = ptr;
}

#[cfg(target_os = "windows")]
pub fn cursor_pos() -> Option<(i32, i32)> {
    win::cursor_pos()
}

#[cfg(target_os = "windows")]
pub fn window_origin(ptr: NativeWindow) -> Option<(i32, i32)> {
    win::window_origin(ptr)
}

#[cfg(target_os = "windows")]
pub fn move_window_to(ptr: NativeWindow, x: i32, y: i32) {
    win::move_to(ptr, x, y);
}

pub fn configure_overlay_frame(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::{AnyObject, Bool};
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setStyleMask: 0usize];
            let _: () = msg_send![ptr, setLevel: 25i64];
            let _: () = msg_send![ptr, setCollectionBehavior: (1usize | (1usize << 8))];
            let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![ptr, setOpaque: Bool::NO];
            let _: () = msg_send![ptr, setHasShadow: Bool::NO];
            let _: () = msg_send![ptr, setIgnoresMouseEvents: Bool::YES];
            let _: () = msg_send![ptr, orderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win::configure_overlay_frame(ptr);
    #[cfg(target_os = "linux")]
    x11::configure_overlay_frame(ptr);
}

pub fn configure_overlay_hud(ptr: NativeWindow) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::{AnyObject, Bool};
        // SAFETY: ptr 来自存活窗口
        unsafe {
            let _: () = msg_send![ptr, setStyleMask: 0usize];
            let _: () = msg_send![ptr, setLevel: 25i64];
            let _: () = msg_send![ptr, setCollectionBehavior: (1usize | (1usize << 8))];
            let _: () = msg_send![ptr, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![ptr, setOpaque: Bool::NO];
            let _: () = msg_send![ptr, setHasShadow: Bool::YES];
            let _: () = msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        }
    }
    #[cfg(target_os = "windows")]
    win::configure_overlay_hud(ptr);
    #[cfg(target_os = "linux")]
    x11::configure_overlay_hud(ptr);
}

pub fn set_overlay_visible(ptr: NativeWindow, visible: bool) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        // SAFETY: ptr 来自存活窗口
        unsafe {
            if visible {
                let _: () =
                    msg_send![ptr, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
            } else {
                let _: () = msg_send![ptr, orderOut: std::ptr::null_mut::<AnyObject>()];
            }
        }
    }
    #[cfg(target_os = "windows")]
    win::set_overlay_visible(ptr, visible);
    #[cfg(target_os = "linux")]
    x11::set_overlay_visible(ptr, visible);
}
