use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// 单实例：首个进程监听本地回环端口；后续进程连接并发送 show 后退出。
pub struct SingleInstance {
    listener: TcpListener,
}

impl SingleInstance {
    pub fn acquire(app_id: &str) -> Result<Option<Self>, String> {
        let port = port_for(app_id);
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                listener
                    .set_nonblocking(true)
                    .map_err(|e| e.to_string())?;
                Ok(Some(Self { listener }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300))
                {
                    let _ = stream.write_all(b"show\n");
                    let _ = stream.flush();
                }
                Ok(None)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// 首个实例轮询：收到 show 请求返回 true。
    pub fn poll_show(&self) -> bool {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let mut buf = [0u8; 16];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if buf[..n].starts_with(b"show") {
                        return true;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return false,
                Err(_) => return false,
            }
        }
    }
}

fn port_for(app_id: &str) -> u16 {
    let mut hash: u32 = 2166136261;
    for b in app_id.bytes() {
        hash ^= b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    47000 + (hash % 1000) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_instance_signals_first() {
        let id = format!("momentocr-test-{}", std::process::id());
        let first = SingleInstance::acquire(&id).unwrap().expect("first instance");
        assert!(SingleInstance::acquire(&id).unwrap().is_none());
        std::thread::sleep(Duration::from_millis(100));
        assert!(first.poll_show());
        assert!(!first.poll_show());
    }
}
