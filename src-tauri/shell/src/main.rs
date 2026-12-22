use gpui::QuitMode;
use moment_shell::autostart::Autostart;
use moment_shell::hotkeys::Hotkeys;
use moment_shell::single_instance::SingleInstance;
use moment_shell::tray::{Tray, TrayEvent};
use std::rc::Rc;
use std::time::Duration;

fn main() {
    let Some(single) = SingleInstance::acquire("com.momentocr.app.spike").expect("single instance")
    else {
        println!("[shell-spike] already running");
        return;
    };

    gpui_platform::headless()
        .with_quit_mode(QuitMode::Explicit)
        .run(|cx| {
            let icon = {
                let bytes = include_bytes!("../../icons/128x128.png");
                let img = image::load_from_memory(bytes)
                    .expect("load icon")
                    .to_rgba8();
                let (w, h) = img.dimensions();
                Tray::new(img.into_raw(), w, h).expect("tray")
            };
            // spike: 托盘图标保持到进程结束
            std::mem::forget(icon);
            println!("[shell-spike] tray ready");

            let mut hotkeys = Hotkeys::new().expect("hotkeys");
            let registrations = hotkeys.register_all(&[
                ("screenshot".to_string(), "CmdOrCtrl+Shift+F12".to_string()),
                ("copy".to_string(), String::new()),
                ("translate".to_string(), String::new()),
            ]);
            for r in &registrations {
                println!(
                    "[shell-spike] shortcut {} ok={} error={:?}",
                    r.action, r.ok, r.error
                );
            }
            let hotkeys = Rc::new(hotkeys);

            if let Ok(exe) = std::env::current_exe() {
                let autostart = Autostart::new("moment-ocr", &exe.display().to_string());
                match autostart {
                    Ok(a) => println!("[shell-spike] autostart enabled={}", a.is_enabled()),
                    Err(e) => println!("[shell-spike] autostart error={e}"),
                }
            }

            let hotkeys_loop = hotkeys.clone();
            cx.spawn(async move |cx| loop {
                smol::Timer::after(Duration::from_millis(50)).await;
                if single.poll_show() {
                    println!("[shell-spike] single-instance show requested");
                }
                while let Some(action) = hotkeys_loop.poll_action() {
                    println!("[shell-spike] hotkey action={action}");
                }
                while let Some(event) = Tray::poll_event() {
                    println!("[shell-spike] tray event={event:?}");
                    if event == TrayEvent::Menu("quit".to_string()) {
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            })
            .detach();
        });
}
