//! Helpers shared by the SDK test binaries: generated media, a streaming byte sink, a fast HTTP
//! client. Each binary uses a subset, so unused items are allowed.
#![allow(dead_code)]

pub mod sink;
pub mod source;
pub mod store;

use std::sync::Arc;
use std::time::Duration;

use relay::clock::{Clock, SystemClock};
use relay::http::{Http, HttpConfig, RetryPolicy};

/// An HTTP client whose retries pause for a millisecond instead of half a second.
pub fn fast_http() -> Http {
    fast_http_with(Arc::new(SystemClock))
}

/// The same, reading time from `clock`.
pub fn fast_http_with(clock: Arc<dyn Clock>) -> Http {
    let config = HttpConfig {
        retry: RetryPolicy {
            base_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        },
        ..HttpConfig::default()
    };
    Http::new(config, clock).expect("the HTTP client builds")
}

/// The process high-water mark of resident memory, in kilobytes (`VmHWM`).
pub fn vm_hwm_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            return rest
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .expect("VmHWM is a number");
        }
    }
    panic!("no VmHWM line in /proc/self/status");
}

/// A listener that serves one request per scripted reply, in order, and then closes for good: the
/// next connection to the address is refused. Each reply is `(status, headers)`, an empty body and
/// `connection: close`; the text `{addr}` in a header value becomes the listener's address. A
/// request is read whole (head and body) before it is answered. It models a platform host that
/// answered a few times and is gone.
pub fn serve_then_vanish(replies: &[(u16, &[(&str, &str)])]) -> std::net::SocketAddr {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address");
    let mut scripted: Vec<(u16, Vec<(String, String)>)> = Vec::new();
    for (status, headers) in replies {
        let mut list = Vec::new();
        for (name, value) in *headers {
            list.push((name.to_string(), value.replace("{addr}", &addr.to_string())));
        }
        scripted.push((*status, list));
    }
    std::thread::spawn(move || {
        let mut listener = Some(listener);
        for (index, (status, headers)) in scripted.iter().enumerate() {
            let Some(open) = listener.as_ref() else {
                return;
            };
            let Ok((mut stream, _)) = open.accept() else {
                return;
            };
            let mut seen: Vec<u8> = Vec::new();
            let mut buffer = [0u8; 65536];
            let mut total: Option<usize> = None;
            loop {
                let n = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                seen.extend_from_slice(&buffer[..n]);
                if total.is_none()
                    && let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&seen[..end]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    total = Some(end + 4 + length);
                }
                if total.is_some_and(|total| seen.len() >= total) {
                    break;
                }
            }
            if index + 1 == scripted.len() {
                listener = None;
            }
            let mut text = format!("HTTP/1.1 {status} Answer\r\ncontent-length: 0\r\n");
            for (name, value) in headers {
                text.push_str(&format!("{name}: {value}\r\n"));
            }
            text.push_str("connection: close\r\n\r\n");
            let _ = stream.write_all(text.as_bytes());
            let _ = stream.flush();
        }
    });
    addr
}

/// A listener that serves exactly one request with `status` and then vanishes.
pub fn answer_once_then_vanish(status: u16) -> std::net::SocketAddr {
    serve_then_vanish(&[(status, &[])])
}
