pub mod autostart;
pub mod hotkeys;
pub mod single_instance;
pub mod tray;

pub fn open_path(path: &str) -> Result<(), String> {
    open::that(path).map_err(|e| e.to_string())
}
