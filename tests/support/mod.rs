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

/// What a scripted server does with one connection.
pub enum Turn {
    /// Reads the request, then answers with `status` and a JSON `body`.
    Reply { status: u16, body: String },
    /// Reads the whole request and closes the connection without a word: the answer is lost.
    DropAfterRequest,
    /// Reads the whole request and stays silent for `real` time before closing: a host that hangs.
    Hang { real: std::time::Duration },
}

/// A listener that handles one connection per turn, in order, then closes for good. Returns its
/// address and the request lines it read (`POST /path`), in order, so a test can count writes.
/// Every answer carries `connection: close`, so each request is a new connection.
pub fn scripted_server(
    turns: Vec<Turn>,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address");
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for turn in turns {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut bytes: Vec<u8> = Vec::new();
            let mut buffer = [0u8; 65536];
            let mut total: Option<usize> = None;
            loop {
                let n = match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                bytes.extend_from_slice(&buffer[..n]);
                if total.is_none()
                    && let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    total = Some(end + 4 + length);
                }
                if total.is_some_and(|total| bytes.len() >= total) {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&bytes);
            let line = head.lines().next().unwrap_or("").to_string();
            let mut parts = line.split_whitespace();
            let request = format!(
                "{} {}",
                parts.next().unwrap_or(""),
                parts.next().unwrap_or("").split('?').next().unwrap_or("")
            );
            seen.lock().expect("log lock").push(request);
            match turn {
                Turn::Reply { status, body } => {
                    let text = format!(
                        "HTTP/1.1 {status} Answer\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(text.as_bytes());
                    let _ = stream.flush();
                }
                Turn::DropAfterRequest => drop(stream),
                Turn::Hang { real } => {
                    std::thread::sleep(real);
                    drop(stream);
                }
            }
        }
    });
    (addr, log)
}
