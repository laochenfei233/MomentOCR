use overlay_proto::{read_msg, write_msg, MainToRenderer, Mode, MonitorFrame, RendererToMain};
use std::io::{BufReader, BufWriter};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// 真实拉起渲染进程验证握手、窗口复用与干净退出；需要桌面图形会话。
/// 运行：cargo test -p moment-renderer --test handshake -- --ignored --nocapture
#[test]
#[ignore = "需要桌面图形会话；用 --ignored 手动运行"]
#[cfg(target_os = "macos")] // 仅 macOS 保温复用窗口；其他平台 Dismiss 后销毁窗口并退出
fn prepare_ready_reuse_and_shutdown() {
    let w = 160u32;
    let h = 120u32;
    let data = vec![0x40u8; (w * h * 4) as usize];
    let (frame_shm, shm_id) = overlay_proto::FrameShm::create(&data).unwrap();

    let bin = env!("CARGO_BIN_EXE_moment-renderer");
    let mut child = Command::new(bin)
        .arg("overlay")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn renderer");
    let mut stdin = BufWriter::new(child.stdin.take().unwrap());
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<RendererToMain>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        while let Ok(Some(msg)) = read_msg::<RendererToMain>(&mut reader) {
            if tx.send(msg).is_err() {
                break;
            }
        }
    });

    let descriptor = |session_id: u64| MainToRenderer::Prepare {
        session_id,
        mode: Mode::Instant,
        cursor_monitor: 0,
        monitors: vec![MonitorFrame {
            index: 0,
            x: 0,
            y: 0,
            width: w,
            height: h,
            scale: 1.0,
            shm_id: shm_id.clone(),
            byte_len: data.len(),
        }],
    };

    for session_id in [1u64, 2u64] {
        write_msg(&mut stdin, &descriptor(session_id)).unwrap();
        loop {
            let msg = rx
                .recv_timeout(Duration::from_secs(8))
                .expect("renderer should become ready");
            eprintln!("renderer msg: {msg:?}");
            if let RendererToMain::Error { message, .. } = &msg {
                panic!("renderer error: {message}");
            }
            if msg == (RendererToMain::Ready { session_id }) {
                break;
            }
        }
        write_msg(&mut stdin, &MainToRenderer::Dismiss { session_id }).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }

    write_msg(&mut stdin, &MainToRenderer::Shutdown).unwrap();
    drop(stdin);
    drop(frame_shm);
    let status = child.wait().expect("renderer should exit");
    assert!(status.success(), "renderer exit: {status:?}");
}
