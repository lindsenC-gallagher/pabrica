//! Plain web fetches for pinned pages and web view tabs: a page's title and its icon.
//! No sign-in is sent; the transport follows `network.proxy`.

use crate::{HttpError, HttpRequest, HttpTransport, Method};

/// The title sits in the head; the rest of a big page is not needed.
const PAGE_HEAD: usize = 256 * 1024;

/// What an icon fetch gives back: PNG (ICO converted) or SVG as is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebIcon {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

async fn get(http: &dyn HttpTransport, url: &str) -> Result<Vec<u8>, HttpError> {
    let req = HttpRequest {
        method: Method::Get,
        url: url.to_owned(),
        headers: Vec::new(),
        body: None,
    };
    let resp = http.send(req).await?;
    if !resp.is_success() {
        return Err(HttpError::Status {
            status: resp.status,
            body: String::new(),
        });
    }
    Ok(resp.body)
}

/// The page's `<title>`, or `None` when it has none.
pub async fn page_title(http: &dyn HttpTransport, url: &str) -> Result<Option<String>, HttpError> {
    let mut body = get(http, url).await?;
    body.truncate(PAGE_HEAD);
    Ok(title_from_html(&String::from_utf8_lossy(&body)))
}

/// The icon at `url`, ready to draw.
pub async fn icon(http: &dyn HttpTransport, url: &str) -> Result<WebIcon, HttpError> {
    icon_bytes(get(http, url).await?)
        .ok_or_else(|| HttpError::Decode("not a PNG, ICO or SVG image".into()))
}

/// Turns downloaded icon bytes into PNG, or keeps SVG. `None` if it is neither.
pub fn icon_bytes(bytes: Vec<u8>) -> Option<WebIcon> {
    if let Ok(decoded) = image::load_from_memory(&bytes) {
        let mut png = std::io::Cursor::new(Vec::new());
        decoded.write_to(&mut png, image::ImageFormat::Png).ok()?;
        return Some(WebIcon {
            content_type: "image/png",
            bytes: png.into_inner(),
        });
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
    head.contains("<svg").then_some(WebIcon {
        content_type: "image/svg+xml",
        bytes,
    })
}

/// The text of the page's `<title>`, with spaces tidied and common entities decoded.
pub fn title_from_html(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let raw = html[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let text = raw
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HttpResponse;
    use crate::testing::FakeTransport;

    fn page(status: u16, body: &[u8]) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![],
            body: body.to_vec(),
        }
    }

    #[tokio::test]
    async fn titles_and_icons_come_back_ready_to_use() {
        let http = FakeTransport::new();
        http.on(
            Method::Get,
            "https://a.test/",
            page(200, b"<html><HEAD><Title x=1>\n Docs &amp; notes </title>"),
        )
        .on(Method::Get, "https://a.test/none", page(200, b"<p>hi</p>"))
        .on(Method::Get, "https://a.test/gone", page(404, b""))
        .on(Method::Get, "https://a.test/i.svg", page(200, b"<svg/>"))
        .on(
            Method::Get,
            "https://a.test/i.html",
            page(200, b"<html>404"),
        );
        assert_eq!(
            page_title(&*http, "https://a.test/")
                .await
                .unwrap()
                .as_deref(),
            Some("Docs & notes")
        );
        assert_eq!(
            page_title(&*http, "https://a.test/none").await.unwrap(),
            None
        );
        assert!(page_title(&*http, "https://a.test/gone").await.is_err());
        let svg = icon(&*http, "https://a.test/i.svg").await.unwrap();
        assert_eq!(svg.content_type, "image/svg+xml");
        assert!(icon(&*http, "https://a.test/i.html").await.is_err());
        assert!(
            http.requests().iter().all(|r| r.headers.is_empty()),
            "no sign-in"
        );
    }

    #[test]
    fn a_title_needs_text() {
        assert_eq!(title_from_html("<title> </title>"), None);
        assert_eq!(title_from_html("<p>no title</p>"), None);
    }

    #[test]
    fn a_jpeg_avatar_becomes_png() {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let got = icon_bytes(jpeg.into_inner()).unwrap();
        assert_eq!(got.content_type, "image/png");
    }
}
