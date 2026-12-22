//! A tiny HTTP server on 127.0.0.1 for the demo: the REST page's sample collection talks to it,
//! and it answers Prometheus queries with made-up lines for the sample dashboard.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Fixed, so the seeded `.http` file and `prometheus_url` can name it.
pub const PORT: u16 = 47_811;
pub const BASE: &str = "http://127.0.0.1:47811";

/// Bigger requests are cut off; the demo never needs them.
const MAX_REQUEST: usize = 1024 * 1024;

/// Listens until the runtime stops. A busy port only costs the REST and dashboard samples.
pub fn spawn() {
    tokio::spawn(async {
        match TcpListener::bind(("127.0.0.1", PORT)).await {
            Ok(l) => serve(l).await,
            Err(e) => tracing::warn!("the demo server could not listen on {BASE}: {e}"),
        }
    });
}

pub async fn serve(listener: TcpListener) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(10), answer(stream)).await;
        });
    }
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: String,
}

async fn answer(mut s: TcpStream) -> std::io::Result<()> {
    let Some(req) = read(&mut s).await? else {
        return Ok(());
    };
    let (status, body) = route(&req, chrono::Utc::now().timestamp());
    let reason = match status {
        200 => "OK",
        201 => "Created",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await?;
    s.write_all(body.as_bytes()).await?;
    s.shutdown().await
}

async fn read(s: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let end = loop {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_REQUEST {
            return Ok(None);
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or("GET").to_owned();
    let target = first.next().unwrap_or("/").to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let len = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(MAX_REQUEST);
    let mut body = buf[end + 4..].to_vec();
    while body.len() < len {
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    Ok(Some(Request {
        method,
        path: path.to_owned(),
        query: query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (decode(k), decode(v))
            })
            .collect(),
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }))
}

/// `%xx` and `+` in a query string.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (
            b[i],
            b.get(i + 1).and_then(|&c| hex(c)),
            b.get(i + 2).and_then(|&c| hex(c)),
        ) {
            (b'+', ..) => out.push(b' '),
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 2;
            }
            (c, ..) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn param<'a>(r: &'a Request, name: &str) -> Option<&'a str> {
    r.query
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// The status and JSON body for one request. `now` is Unix seconds.
fn route(r: &Request, now: i64) -> (u16, String) {
    let json = |v: serde_json::Value| v.to_string();
    match (r.method.as_str(), r.path.as_str()) {
        (_, "/api/v1/query_range") => {
            let num = |n: &str, d: i64| {
                param(r, n)
                    .and_then(|v| v.parse::<f64>().ok())
                    .map_or(d, |v| v as i64)
            };
            let end = num("end", now);
            let start = num("start", end - 3600).min(end);
            let step = num("step", 60).max(1);
            (
                200,
                json(prometheus(
                    param(r, "query").unwrap_or_default(),
                    start,
                    end,
                    step,
                    true,
                )),
            )
        }
        (_, "/api/v1/query") => {
            let at = param(r, "time")
                .and_then(|v| v.parse::<f64>().ok())
                .map_or(now, |v| v as i64);
            (
                200,
                json(prometheus(
                    param(r, "query").unwrap_or_default(),
                    at,
                    at,
                    1,
                    false,
                )),
            )
        }
        ("GET", "/api/cardholders") => {
            let top = param(r, "top")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(10);
            let all = [("Sam", "Example"), ("Lee", "Sample"), ("Ana", "Demo")];
            let list: Vec<_> = all
                .iter()
                .take(top)
                .enumerate()
                .map(|(i, (f, l))| serde_json::json!({ "id": 100 + i, "firstName": f, "lastName": l }))
                .collect();
            (200, json(serde_json::json!({ "results": list })))
        }
        ("POST", "/api/cardholders") => {
            let sent: serde_json::Value = serde_json::from_str(&r.body).unwrap_or_default();
            let mut made = serde_json::json!({ "id": 104 });
            if let (Some(m), Some(s)) = (made.as_object_mut(), sent.as_object()) {
                m.extend(s.clone());
            }
            (201, json(made))
        }
        (_, p) if p.starts_with("/echo") => {
            let body: serde_json::Value = serde_json::from_str(&r.body)
                .unwrap_or_else(|_| serde_json::Value::String(r.body.clone()));
            let headers: serde_json::Map<_, _> = r
                .headers
                .iter()
                .map(|(k, v)| (k.to_lowercase(), serde_json::Value::String(v.clone())))
                .collect();
            let query: serde_json::Map<_, _> = r
                .query
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                .collect();
            (
                200,
                json(serde_json::json!({
                    "method": r.method,
                    "path": r.path,
                    "query": query,
                    "headers": headers,
                    "body": body,
                })),
            )
        }
        _ => (
            404,
            json(serde_json::json!({ "error": format!("no demo route {}", r.path) })),
        ),
    }
}

/// Two made-up series for any query: smooth waves, so a dashboard has lines to draw.
fn prometheus(query: &str, start: i64, end: i64, step: i64, range: bool) -> serde_json::Value {
    let seed = query
        .bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
    let base = f64::from(seed % 90 + 10);
    let series: Vec<_> = ["doors-api", "alarms-api"]
        .iter()
        .enumerate()
        .map(|(i, service)| {
            let at = |t: i64| {
                let x = t as f64 / 600.0 + i as f64;
                let v = base * (1.0 + 0.3 * x.sin() + 0.1 * (x * 3.7).cos()) / (i as f64 + 1.0);
                serde_json::json!([t, format!("{v:.3}")])
            };
            let metric = serde_json::json!({ "service": service, "namespace": "demo" });
            if range {
                let points: Vec<_> = (0..=((end - start) / step).min(11_000))
                    .map(|k| at(start + k * step))
                    .collect();
                serde_json::json!({ "metric": metric, "values": points })
            } else {
                serde_json::json!({ "metric": metric, "value": at(end) })
            }
        })
        .collect();
    let kind = if range { "matrix" } else { "vector" };
    serde_json::json!({ "status": "success", "data": { "resultType": kind, "result": series } })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn get(addr: std::net::SocketAddr, req: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn echoes_requests_and_answers_prometheus() {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l));
        let echo = get(
            addr,
            "POST /echo?hello=wor%20ld HTTP/1.1\r\nHost: x\r\nContent-Length: 9\r\n\r\n{\"a\": 1}\n",
        )
        .await;
        assert!(echo.starts_with("HTTP/1.1 200"), "{echo}");
        assert!(echo.contains("\"hello\":\"wor ld\""), "{echo}");
        assert!(echo.contains("\"body\":{\"a\":1}"), "{echo}");
        let prom = get(
            addr,
            "GET /api/v1/query_range?query=up&start=0&end=600&step=60 HTTP/1.1\r\n\r\n",
        )
        .await;
        let body = prom.split("\r\n\r\n").nth(1).unwrap();
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            v["data"]["result"][0]["values"].as_array().unwrap().len(),
            11
        );
    }
}
