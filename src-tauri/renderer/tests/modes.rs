use overlay_proto::{
    read_msg, write_msg, AppToMain, MainSettings, MainSnapshot, MainToApp, MainToPin, MainToScroll,
    PinToMain, ScrollState, ScrollToMain,
};
use std::io::{BufReader, BufWriter};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn read_channel<T: Send + 'static>(
    stdout: impl std::io::Read + Send + 'static,
) -> mpsc::Receiver<T>
where
    T: serde::de::DeserializeOwned,
{
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        while let Ok(Some(msg)) = read_msg::<T>(&mut reader) {
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    rx
}

fn sample_snapshot() -> MainSnapshot {
    MainSnapshot {
        settings: MainSettings::default(),
        configured_keys: vec![],
        history: vec![],
        processing: false,
        result_text: String::new(),
        result_rev: 0,
        result_error: None,
        result_language: "auto".to_string(),
        result_confidence: 0.0,
        translation: String::new(),
        translation_feedback: None,
        files: vec![],
        update_phase: "idle".to_string(),
        update_version: None,
        update_percent: -1,
        update_message: None,
        last_shot_path: None,
        long_result: None,
        ocr_plugins: vec![],
        translation_plugins: vec![],
        shortcut_issues: vec![],
        banner: None,
            permission_prompt: None,
    }
}

/// 真实拉起主窗口渲染进程：Ready → 快照 → 隐藏采集确认 → 恢复 → 干净退出。
#[test]
#[ignore = "需要桌面图形会话；用 --ignored 手动运行"]
fn main_window_protocol_roundtrip() {
    let bin = env!("CARGO_BIN_EXE_moment-renderer");
    let mut child = Command::new(bin)
        .arg("main")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn main renderer");
    let mut stdin = BufWriter::new(child.stdin.take().unwrap());
    let rx = read_channel::<AppToMain>(child.stdout.take().unwrap());

    let ready = rx.recv_timeout(Duration::from_secs(8)).expect("ready");
    assert_eq!(ready, AppToMain::Ready);

    write_msg(
        &mut stdin,
        &MainToApp::Snapshot {
            snapshot: sample_snapshot(),
        },
    )
    .unwrap();
    write_msg(&mut stdin, &MainToApp::HideForCapture { seq: 7 }).unwrap();
    let ack = rx.recv_timeout(Duration::from_secs(8)).expect("hidden ack");
    assert_eq!(ack, AppToMain::HiddenAck { seq: 7 });

    write_msg(&mut stdin, &MainToApp::SetSharing { readonly: true }).unwrap();
    write_msg(&mut stdin, &MainToApp::RestoreWindow).unwrap();
    write_msg(&mut stdin, &MainToApp::Shutdown).unwrap();
    drop(stdin);
    let status = child.wait().expect("main exit");
    assert!(status.success(), "main exit: {status:?}");
}

/// 真实拉起长截图辅助窗进程：Ready → 状态/预览推送 → 抓帧隐藏确认 → 恢复 → 退出。
#[test]
#[ignore = "需要桌面图形会话；用 --ignored 手动运行"]
fn scroll_windows_state_and_hide_ack() {
    let bin = env!("CARGO_BIN_EXE_moment-renderer");
    let dir = std::env::temp_dir();
    let preview = dir.join(format!("scroll-mode-test-{}.png", std::process::id()));
    let img = image::RgbaImage::from_pixel(16, 32, image::Rgba([200, 80, 40, 255]));
    img.save(&preview).expect("save preview");
    let mut child = Command::new(bin)
        .arg("scroll")
        .args([
            "100", "100", "400", "300", "3", "3", "3", "3", "600", "100", "240", "340", "1.0",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn scroll renderer");
    let mut stdin = BufWriter::new(child.stdin.take().unwrap());
    let rx = read_channel::<ScrollToMain>(child.stdout.take().unwrap());

    let ready = rx.recv_timeout(Duration::from_secs(8)).expect("scroll ready");
    assert_eq!(ready, ScrollToMain::Ready);

    write_msg(
        &mut stdin,
        &MainToScroll::State {
            state: ScrollState {
                active: true,
                mode: "auto".to_string(),
                auto_supported: true,
                frames: 2,
                width: 400,
                height: 500,
                note: None,
                border_insets: [3, 3, 3, 3],
                scale: 1.0,
                preview_version: 1,
            },
            preview_path: Some(preview.to_string_lossy().to_string()),
        },
    )
    .unwrap();
    write_msg(&mut stdin, &MainToScroll::HideHud { seq: 3 }).unwrap();
    let ack = rx
        .recv_timeout(Duration::from_secs(8))
        .expect("hud hidden ack");
    assert_eq!(ack, ScrollToMain::HudHidden { seq: 3 });
    write_msg(&mut stdin, &MainToScroll::ShowHud).unwrap();
    write_msg(&mut stdin, &MainToScroll::Shutdown).unwrap();
    drop(stdin);
    let status = child.wait().expect("scroll exit");
    let _ = std::fs::remove_file(&preview);
    assert!(status.success(), "scroll exit: {status:?}");
}

/// 真实拉起贴图窗口进程：显示/隐藏/恢复穿透命令可投递并干净退出。
#[test]
#[ignore = "需要桌面图形会话；用 --ignored 手动运行"]
fn pin_window_lifecycle() {
    let bin = env!("CARGO_BIN_EXE_moment-renderer");
    let dir = std::env::temp_dir();
    let image_path = dir.join(format!("pin-mode-test-{}.png", std::process::id()));
    let img = image::RgbaImage::from_pixel(120, 80, image::Rgba([30, 140, 220, 255]));
    img.save(&image_path).expect("save pin image");
    let mut child = Command::new(bin)
        .arg("pin")
        .arg("pin-mode-test")
        .arg(&image_path)
        .args(["100", "100", "120", "80"])
        .arg(dir.to_string_lossy().to_string())
        .arg("1.0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn pin renderer");
    let mut stdin = BufWriter::new(child.stdin.take().unwrap());
    let _rx = read_channel::<PinToMain>(child.stdout.take().unwrap());
    std::thread::sleep(Duration::from_millis(600));
    assert!(child.try_wait().unwrap().is_none(), "pin window should stay alive");
    write_msg(&mut stdin, &MainToPin::SetVisible { visible: false }).unwrap();
    write_msg(&mut stdin, &MainToPin::SetVisible { visible: true }).unwrap();
    write_msg(&mut stdin, &MainToPin::ReleaseThrough).unwrap();
    write_msg(&mut stdin, &MainToPin::Shutdown).unwrap();
    drop(stdin);
    let status = child.wait().expect("pin exit");
    let _ = std::fs::remove_file(&image_path);
    assert!(status.success(), "pin exit: {status:?}");
}
