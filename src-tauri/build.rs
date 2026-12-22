fn main() {
    // 默认就会解析 src-tauri/permissions/**/* 生成应用命令 ACL（__app__），
    // 运行时按窗口能力清单鉴权。
    // GPUI 依赖也会嵌入 Windows 清单；这里关闭 Tauri 默认清单，避免链接时重复 MANIFEST 资源。
    let attributes = tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new_without_app_manifest(),
    );
    tauri_build::try_build(attributes).expect("error while running tauri build");
}
