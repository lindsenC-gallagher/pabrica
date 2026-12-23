//! Runs a test page in a headless Edge.

use std::io::{Read, Write};
use std::sync::mpsc::RecvTimeoutError;

/// Serves `page` at `path` and returns what the page posts to `/result`.
pub(crate) fn run(page: String, path: &str) -> Result<String, RecvTimeoutError> {
    let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let dir = std::env::temp_dir().join(format!("pabrica-edge-{}-{port}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for mut s in server.incoming().flatten() {
            let tx = tx.clone();
            let page = page.clone();
            std::thread::spawn(move || {
                let mut asked = Vec::new();
                let mut buf = [0; 4096];
                while let Ok(n @ 1..) = s.read(&mut buf) {
                    asked.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&asked);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    if !head.starts_with("POST /result") {
                        break;
                    }
                    if !body.is_empty() {
                        let _ = tx.send(body.to_owned());
                        break;
                    }
                }
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
            });
        }
    });
    let mut browser = std::process::Command::new(edge)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--remote-debugging-port=0",
        ])
        .arg(format!("--user-data-dir={}", dir.display()))
        .arg(format!("http://127.0.0.1:{port}{path}"))
        .spawn()
        .unwrap();
    let result = rx.recv_timeout(std::time::Duration::from_secs(300));
    let _ = browser.kill();
    let _ = browser.wait();
    let _ = std::fs::remove_dir_all(&dir);
    result
}
