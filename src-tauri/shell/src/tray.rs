use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    Menu(String),
    LeftClick,
}

pub struct Tray {
    _icon: TrayIcon,
}

impl Tray {
    pub fn new(icon_rgba: Vec<u8>, width: u32, height: u32) -> Result<Self, String> {
        let icon = tray_icon::Icon::from_rgba(icon_rgba, width, height).map_err(|e| e.to_string())?;
        let screenshot = MenuItem::with_id("screenshot", "截图识别", true, None);
        let show = MenuItem::with_id("show", "显示主窗口", true, None);
        let quit = MenuItem::with_id("quit", "退出", true, None);
        let separator = PredefinedMenuItem::separator();
        let items: Vec<&dyn tray_icon::menu::IsMenuItem> =
            vec![&screenshot, &show, &separator, &quit];
        let menu = Menu::with_items(&items).map_err(|e| e.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_id("main")
            .with_tooltip("须臾OCR")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { _icon: icon })
    }

    pub fn poll_event() -> Option<TrayEvent> {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            return Some(TrayEvent::Menu(event.id.0));
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                return Some(TrayEvent::LeftClick);
            }
        }
        None
    }
}
