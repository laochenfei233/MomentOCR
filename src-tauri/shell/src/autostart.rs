use auto_launch::{AutoLaunch, AutoLaunchBuilder};

pub struct Autostart {
    inner: AutoLaunch,
}

impl Autostart {
    pub fn new(app_name: &str, app_path: &str) -> Result<Self, String> {
        let mut builder = AutoLaunchBuilder::new();
        builder.set_app_name(app_name).set_app_path(app_path);
        #[cfg(target_os = "macos")]
        builder.set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent);
        #[cfg(target_os = "linux")]
        builder.set_linux_launch_mode(auto_launch::LinuxLaunchMode::XdgAutostart);
        let inner = builder.build().map_err(|e| e.to_string())?;
        Ok(Self { inner })
    }

    pub fn enable(&self) -> Result<(), String> {
        self.inner.enable().map_err(|e| e.to_string())
    }

    pub fn disable(&self) -> Result<(), String> {
        self.inner.disable().map_err(|e| e.to_string())
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.is_enabled().unwrap_or(false)
    }
}
