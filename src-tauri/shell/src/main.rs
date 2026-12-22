use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager};
use gpui::QuitMode;
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIconBuilder, TrayIconEvent};

fn main() {
    gpui_platform::headless()
        .with_quit_mode(QuitMode::Explicit)
        .run(|cx| {
            let icon = {
                let bytes = include_bytes!("../../icons/128x128.png");
                let img = image::load_from_memory(bytes)
                    .expect("load icon")
                    .to_rgba8();
                let (w, h) = img.dimensions();
                tray_icon::Icon::from_rgba(img.into_raw(), w, h).expect("tray icon")
            };

            let screenshot = MenuItem::with_id("screenshot", "截图识别", true, None);
            let show = MenuItem::with_id("show", "显示主窗口", true, None);
            let quit = MenuItem::with_id("quit", "退出", true, None);
            let separator = PredefinedMenuItem::separator();
            let items: Vec<&dyn tray_icon::menu::IsMenuItem> =
                vec![&screenshot, &show, &separator, &quit];
            let menu = Menu::with_items(&items).expect("tray menu");

            let tray = TrayIconBuilder::new()
                .with_id("main")
                .with_tooltip("须臾OCR")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_icon(icon)
                .build()
                .expect("build tray");
            // spike: 保持托盘存活到进程结束
            std::mem::forget(tray);
            println!("[shell-spike] tray ready");

            let manager = GlobalHotKeyManager::new().expect("hotkey manager");
            let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::F12);
            manager.register(hotkey).expect("register hotkey");
            println!("[shell-spike] hotkey registered id={}", hotkey.id());
            std::mem::forget(manager);

            cx.spawn(async move |cx| loop {
                smol::Timer::after(Duration::from_millis(50)).await;
                while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
                    println!("[shell-spike] hotkey event id={} state={:?}", event.id(), event.state());
                }
                while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                    println!("[shell-spike] tray event {:?}", event);
                }
                while let Ok(event) = MenuEvent::receiver().try_recv() {
                    println!("[shell-spike] menu event id={:?}", event.id);
                    if event.id == "quit" {
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            })
            .detach();
        });
}
