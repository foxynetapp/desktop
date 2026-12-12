//! The USUB login's loopback redirect (RFC 8252 §7.3): one `GET /callback` on 127.0.0.1, answered with a static
//! page. Anything else (a favicon, a stray probe) gets a 404 and the wait goes on.

use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};

/// Waits for the callback until `cancel` or `deadline`; returns its request target (`/callback?…`). Errors are
/// catalog ids (`usub-login-cancelled`, `usub-login-timeout`). The target is never logged: it carries the code.
pub fn wait(listener: &TcpListener, page: &str, cancel: &AtomicBool, deadline: Instant) -> Result<String> {
    listener.set_nonblocking(true)?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("usub-login-cancelled");
        }
        if Instant::now() >= deadline {
            bail!("usub-login-timeout");
        }
        let mut stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_nonblocking(false)?;
        // browsers open connections that never send anything
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 8192 {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let mut first = head.lines().next().unwrap_or_default().split(' ');
        let (method, target) = (first.next().unwrap_or_default(), first.next().unwrap_or_default().to_string());
        if method == "GET" && target.split('?').next() == Some("/callback") {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
            return Ok(target);
        }
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
}

/// The page the browser shows after the callback: `text` only, escaped.
pub fn page(lang: &str, rtl: bool, text: &str) -> String {
    let esc = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let dir = if rtl { "rtl" } else { "ltr" };
    format!("<!doctype html><html lang=\"{lang}\" dir=\"{dir}\"><meta charset=\"utf-8\"><title>Foxy</title><body style=\"font:16px system-ui;margin:3em\"><p>{esc}</p></body></html>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stray_request_then_callback() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let client = std::thread::spawn(move || {
            let get = |path: &str| {
                let mut s = std::net::TcpStream::connect(addr).unwrap();
                write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).unwrap();
                out
            };
            (get("/favicon.ico"), get("/callback?code=x&state=y"))
        });
        let cancel = AtomicBool::new(false);
        let target = wait(&l, "<p>ok</p>", &cancel, Instant::now() + Duration::from_secs(10)).unwrap();
        assert_eq!(target, "/callback?code=x&state=y");
        let (stray, cb) = client.join().unwrap();
        assert!(stray.starts_with("HTTP/1.1 404"));
        assert!(cb.starts_with("HTTP/1.1 200") && cb.ends_with("<p>ok</p>"));
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(wait(&l, "", &cancel, Instant::now() + Duration::from_secs(10)).unwrap_err().to_string(), "usub-login-cancelled");
    }
}
