//! The shared markdown pane with attachment and mermaid support. Owned by stream S12.
//!
//! [`MarkdownPane`] wraps gpui-component's markdown view. It resolves `attachment://` image
//! URLs against the data folder and draws fenced `mermaid` blocks through a
//! [`MermaidRenderer`]. When a diagram cannot be drawn, the block shows as code with an
//! "Open rendered in browser" button (decision D23). A click on a drawn diagram opens
//! [`crate::lightbox`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, Asset, ElementId, Image, ImageCacheError, ImageFormat, ImageSource, InteractiveElement,
    IntoElement, ParentElement, RenderImage, RenderOnce, SharedString, SharedUri,
    StatefulInteractiveElement, Styled, Window, div, img,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{Command, EngineHandle, ProviderId, Reply};

/// Images in a PR, issue or work item body. Web URLs go through `image.get`, so the engine
/// fetches them with that account's sign-in and refuses hosts that are not the provider's.
#[derive(Clone)]
pub struct RemoteImages {
    engine: EngineHandle,
    provider: ProviderId,
}

impl RemoteImages {
    pub fn new(engine: EngineHandle, provider: ProviderId) -> Self {
        Self { engine, provider }
    }

    /// The `image_source` resolver for a markdown view.
    pub fn resolver(&self) -> impl Fn(&SharedUri) -> ImageSource + Send + Sync + 'static {
        let this = self.clone();
        move |uri: &SharedUri| this.source(uri.as_ref())
    }

    pub fn source(&self, url: &str) -> ImageSource {
        if !is_web_url(url) {
            return ImageSource::from(url.to_string());
        }
        let key = RemoteImage {
            provider: self.provider.clone(),
            url: url.to_owned(),
            engine: self.engine.clone(),
        };
        ImageSource::Custom(Arc::new(move |window, cx| {
            window.use_asset::<RemoteImage>(&key, cx)
        }))
    }
}

fn is_web_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// One image to load; the engine rides along but is not part of its identity.
#[derive(Clone)]
struct RemoteImage {
    provider: ProviderId,
    url: String,
    engine: EngineHandle,
}

impl PartialEq for RemoteImage {
    fn eq(&self, other: &Self) -> bool {
        (&self.provider, &self.url) == (&other.provider, &other.url)
    }
}

impl Hash for RemoteImage {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (&self.provider, &self.url).hash(state);
    }
}

impl Asset for RemoteImage {
    type Source = RemoteImage;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let svg = cx.svg_renderer();
        async move {
            let fail = |e: String| ImageCacheError::Asset(e.into());
            let cmd = Command::ImageGet {
                provider: source.provider.clone(),
                url: source.url.clone(),
            };
            let (content_type, bytes) = match source.engine.call(cmd).await {
                Ok(Reply::Image {
                    content_type,
                    bytes,
                }) => (content_type, bytes),
                Ok(other) => return Err(fail(format!("unexpected reply {other:?}"))),
                Err(e) => return Err(fail(e.to_string())),
            };
            let format = image_format(content_type.as_deref(), &bytes)
                .ok_or_else(|| fail(format!("{} is not an image", source.url)))?;
            Image::from_bytes(format, bytes)
                .to_image_data(svg)
                .map_err(|e| ImageCacheError::Other(Arc::new(e)))
        }
    }
}

/// The format from the content type, else from the first bytes.
pub fn image_format(content_type: Option<&str>, bytes: &[u8]) -> Option<ImageFormat> {
    if let Some(f) = content_type.and_then(ImageFormat::from_mime_type) {
        return Some(f);
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]).to_ascii_lowercase();
    Some(if bytes.starts_with(b"\x89PNG") {
        ImageFormat::Png
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else if bytes.starts_with(b"GIF8") {
        ImageFormat::Gif
    } else if bytes.len() >= 12 && &bytes[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else if head.contains("<svg") {
        ImageFormat::Svg
    } else {
        return None;
    })
}

/// Turns mermaid source into SVG. Swap the implementation without touching the views.
pub trait MermaidRenderer: Send + Sync {
    fn render_svg(&self, source: &str, dark: bool) -> Result<String, MermaidError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MermaidError {
    /// The renderer rejected the diagram.
    Invalid(String),
}

impl fmt::Display for MermaidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MermaidError::Invalid(e) => write!(f, "Could not draw this diagram: {e}"),
        }
    }
}

/// Draws diagrams in-process with `mermaid-rs-renderer`, in the app's light or dark scheme.
pub struct InApp;

impl MermaidRenderer for InApp {
    fn render_svg(&self, source: &str, dark: bool) -> Result<String, MermaidError> {
        use mermaid_rs_renderer::{RenderOptions, Theme, render_with_options};
        let options = RenderOptions {
            theme: if dark { Theme::dark() } else { Theme::modern() },
            ..RenderOptions::default()
        };
        // The renderer is young; a panic on odd input must not take the app down.
        match std::panic::catch_unwind(|| render_with_options(source, options)) {
            Ok(Ok(svg)) => Ok(svg),
            Ok(Err(e)) => Err(MermaidError::Invalid(e.to_string())),
            Err(_) => Err(MermaidError::Invalid("the renderer crashed".into())),
        }
    }
}

/// The ids of the parts of a flowchart, or none when it cannot be read.
pub fn part_ids(source: &str) -> Vec<String> {
    let parsed = std::panic::catch_unwind(|| mermaid_rs_renderer::parse_mermaid(source));
    let Ok(Ok(parsed)) = parsed else {
        return Vec::new();
    };
    parsed.graph.nodes.into_keys().collect()
}

/// The renderer the app uses.
pub fn default_renderer() -> Arc<dyn MermaidRenderer> {
    Arc::new(InApp)
}

/// A piece of markdown source: plain markdown, or the body of a fenced mermaid block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Markdown(String),
    Mermaid(String),
}

/// Splits out fenced `mermaid` blocks. Fences of other languages are left alone, even when
/// they contain a mermaid fence as text.
pub fn split_blocks(source: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut md = String::new();
    let mut mermaid: Option<(String, String)> = None;
    // The fence that opened the current non-mermaid code block.
    let mut other_fence: Option<String> = None;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some((fence, body)) = &mut mermaid {
            if is_close(trimmed, fence) {
                out.push(Block::Mermaid(std::mem::take(body)));
                mermaid = None;
            } else {
                body.push_str(line);
            }
            continue;
        }
        if let Some(fence) = &other_fence {
            if is_close(trimmed, fence) {
                other_fence = None;
            }
            md.push_str(line);
            continue;
        }
        if let Some((fence, info)) = open_fence(trimmed) {
            if info.split_whitespace().next() == Some("mermaid") {
                if !md.trim().is_empty() {
                    out.push(Block::Markdown(std::mem::take(&mut md)));
                }
                md.clear();
                mermaid = Some((fence, String::new()));
                continue;
            }
            other_fence = Some(fence);
        }
        md.push_str(line);
    }
    // An unclosed mermaid fence runs to the end, as in CommonMark.
    if let Some((_, body)) = mermaid {
        out.push(Block::Mermaid(body));
    }
    if !md.trim().is_empty() {
        out.push(Block::Markdown(md));
    }
    out
}

fn open_fence(line: &str) -> Option<(String, &str)> {
    let ch = line.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = line.chars().take_while(|c| *c == ch).count();
    (n >= 3).then(|| (line[..n].to_string(), line[n..].trim()))
}

fn is_close(line: &str, fence: &str) -> bool {
    let Some(ch) = fence.chars().next() else {
        return false;
    };
    let n = line.chars().take_while(|c| *c == ch).count();
    n >= fence.len() && line[n..].trim().is_empty()
}

/// Where an `attachment://` URL points. `attachment://<todo>/<file>` is taken as is;
/// a bare `attachment://<file>` is looked up under `owner`'s folder.
pub fn attachment_path(url: &str, attachments_dir: &Path, owner: Option<&str>) -> Option<PathBuf> {
    let rest = url.strip_prefix("attachment://")?;
    if rest.is_empty() || rest.split(['/', '\\']).any(|p| p == "..") {
        return None;
    }
    Some(match (rest.contains('/'), owner) {
        (true, _) => attachments_dir.join(rest),
        (false, Some(o)) => attachments_dir.join(o).join(rest),
        (false, None) => attachments_dir.join(rest),
    })
}

/// The data folder's `attachments` directory.
pub fn attachments_dir() -> PathBuf {
    pabrica_config::Paths::from_system()
        .data_dir
        .join("attachments")
}

/// Markdown with images, attachments and mermaid diagrams. Cheap to build every frame.
#[derive(IntoElement)]
pub struct MarkdownPane {
    id: SharedString,
    source: SharedString,
    owner: Option<String>,
    attachments: PathBuf,
    mermaid: Arc<dyn MermaidRenderer>,
}

impl MarkdownPane {
    pub fn new(id: impl Into<SharedString>, source: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            owner: None,
            attachments: attachments_dir(),
            mermaid: default_renderer(),
        }
    }

    /// The todo (or other owner) whose attachment folder bare `attachment://` names live in.
    pub fn owner(mut self, owner: impl Into<String>) -> Self {
        self.owner = Some(owner.into());
        self
    }

    pub fn mermaid(mut self, renderer: Arc<dyn MermaidRenderer>) -> Self {
        self.mermaid = renderer;
        self
    }
}

impl RenderOnce for MarkdownPane {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let dark = cx.theme().is_dark();
        let mut col = v_flex().w_full().gap_2();
        // CRLF bodies (GitHub, ADO) would otherwise show a blank line between code lines.
        let source = self.source.replace("\r\n", "\n");
        for (i, block) in split_blocks(&source).into_iter().enumerate() {
            let id = SharedString::from(format!("{}-{i}", self.id));
            col = col.child(match block {
                Block::Markdown(md) => {
                    let dir = self.attachments.clone();
                    let owner = self.owner.clone();
                    TextView::markdown(ElementId::Name(id), md)
                        .style(code_style())
                        .selectable(true)
                        .on_link_click(|url, ev, _, cx| crate::webview::open_click(url, ev, cx))
                        .image_source(move |uri: &SharedUri| {
                            match attachment_path(uri.as_ref(), &dir, owner.as_deref()) {
                                Some(p) => ImageSource::from(p),
                                None => ImageSource::from(uri.to_string()),
                            }
                        })
                        .into_any_element()
                }
                Block::Mermaid(src) => {
                    diagram(id, src, self.mermaid.as_ref(), dark, cx).into_any_element()
                }
            });
        }
        col
    }
}

/// A drawn diagram and its SVG source, or why it could not be drawn.
type Rendered = Result<(Arc<Image>, String), MermaidError>;

thread_local! {
    static DIAGRAMS: RefCell<HashMap<u64, Rendered>> =
        RefCell::new(HashMap::new());
}

/// Code blocks set tighter than the 1.6 default, so a JSON or log sample reads as one block.
pub(crate) fn code_style() -> gpui_component::text::TextViewStyle {
    gpui_component::text::TextViewStyle {
        code_block: gpui::StyleRefinement::default().line_height(gpui::relative(1.3)),
        ..Default::default()
    }
}

fn key(src: &str, dark: bool) -> u64 {
    let mut h = DefaultHasher::new();
    (src, dark).hash(&mut h);
    h.finish()
}

/// Renders once per source and theme; the views redraw often.
fn rendered(src: &str, dark: bool, renderer: &dyn MermaidRenderer) -> Rendered {
    let k = key(src, dark);
    DIAGRAMS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > 64 {
            cache.clear();
        }
        cache
            .entry(k)
            .or_insert_with(|| {
                renderer.render_svg(src, dark).map(|svg| {
                    (
                        Arc::new(Image::from_bytes(
                            ImageFormat::Svg,
                            svg.clone().into_bytes(),
                        )),
                        svg,
                    )
                })
            })
            .clone()
    })
}

pub(crate) fn diagram(
    id: SharedString,
    src: String,
    renderer: &dyn MermaidRenderer,
    dark: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    match rendered(&src, dark, renderer) {
        Ok((image, svg)) => div()
            .id(id)
            .cursor_pointer()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            // A click opens the in-app lightbox with zoom and pan.
            .on_click({
                let image = image.clone();
                move |_, window, cx| crate::lightbox::open(image.clone(), &svg, window, cx)
            })
            .child(img(image).max_w_full())
            .into_any_element(),
        Err(e) => {
            crate::telemetry::error(cx, "render.mermaid", &e.to_string());
            let page = mermaid_page(&src);
            v_flex()
                .w_full()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(theme.muted)
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("mermaid · {e}")),
                        )
                        .child(
                            Button::new(id)
                                .flex_none()
                                .label("Open rendered in browser")
                                .xsmall()
                                .ghost()
                                .on_click(move |_, _, cx| open_temp(cx, &page, "html")),
                        ),
                )
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_sm()
                        .whitespace_normal()
                        .child(src),
                )
                .into_any_element()
        }
    }
}

/// A standalone page that draws the diagram with mermaid.js.
pub fn mermaid_page(src: &str) -> String {
    let escaped = src
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Diagram</title></head>\
         <body style=\"font-family:sans-serif\"><pre class=\"mermaid\">{escaped}</pre>\
         <script type=\"module\">import mermaid from \
         'https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs';\
         mermaid.initialize({{startOnLoad:true}});</script></body></html>"
    )
}

/// Writes `content` to a temp file and opens it with the system handler.
fn open_temp(cx: &mut App, content: &str, ext: &str) {
    let dir = std::env::temp_dir().join("pabrica-diagrams");
    let path = dir.join(format!("{:x}.{ext}", key(content, false)));
    if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&path, content).is_ok() {
        // Our own generated file, never a link from content.
        cx.open_url(&file_url(&path));
    }
}

fn file_url(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/");
    if p.starts_with('/') {
        format!("file://{p}")
    } else {
        format!("file:///{p}")
    }
}

/// Picker lines for `source`: each link, then each diagram, which opens in the lightbox.
pub fn picks(
    source: &str,
    renderer: Arc<dyn MermaidRenderer>,
    cx: &App,
) -> Vec<crate::link_picker::Item> {
    let dark = cx.theme().is_dark();
    let mut items = Vec::new();
    let mut diagrams = 0;
    for block in split_blocks(source) {
        match block {
            Block::Markdown(md) => {
                let links = crate::link_picker::links_in(&md).into_iter();
                items.extend(
                    links.map(|(l, u)| crate::link_picker::Item::url(format!("{l}  {u}"), u)),
                );
            }
            Block::Mermaid(src) => {
                diagrams += 1;
                let renderer = renderer.clone();
                items.push(crate::link_picker::Item {
                    label: format!("Diagram {diagrams}"),
                    does: std::rc::Rc::new(move |window, cx| {
                        match rendered(&src, dark, renderer.as_ref()) {
                            Ok((image, svg)) => crate::lightbox::open(image, &svg, window, cx),
                            Err(_) => open_temp(cx, &mermaid_page(&src), "html"),
                        }
                    }),
                });
            }
        }
    }
    items
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_mermaid_out_of_markdown() {
        let src = "# Plan\n\n```mermaid\nflowchart LR\n  A-->B\n```\nafter\n";
        assert_eq!(
            split_blocks(src),
            [
                Block::Markdown("# Plan\n\n".into()),
                Block::Mermaid("flowchart LR\n  A-->B\n".into()),
                Block::Markdown("after\n".into()),
            ]
        );
    }

    #[test]
    fn leaves_other_fences_alone() {
        let src = "````md\n```mermaid\nx\n```\n````\n";
        assert_eq!(split_blocks(src), [Block::Markdown(src.into())]);
        let plain = "text\n```rust\nfn main() {}\n```\n";
        assert_eq!(split_blocks(plain), [Block::Markdown(plain.into())]);
    }

    #[test]
    fn unclosed_mermaid_runs_to_the_end() {
        assert_eq!(
            split_blocks("~~~ mermaid\ngraph TD"),
            [Block::Mermaid("graph TD".into())]
        );
    }

    #[test]
    fn empty_source_has_no_blocks() {
        assert!(split_blocks("").is_empty());
    }

    #[test]
    fn attachment_paths() {
        let dir = Path::new("/data/attachments");
        assert_eq!(
            attachment_path("attachment://a.png", dir, Some("todo_1")),
            Some(dir.join("todo_1").join("a.png"))
        );
        assert_eq!(
            attachment_path("attachment://todo_2/b.png", dir, Some("todo_1")),
            Some(dir.join("todo_2/b.png"))
        );
        assert_eq!(attachment_path("attachment://../x", dir, None), None);
        assert_eq!(attachment_path("https://x/y.png", dir, None), None);
    }

    #[test]
    fn mermaid_page_escapes_html() {
        let page = mermaid_page("A-->B<script>");
        assert!(page.contains("A--&gt;B&lt;script&gt;"));
    }

    #[test]
    fn in_app_draws_and_rejects() {
        let svg = InApp.render_svg("flowchart LR; A-->B", true).unwrap();
        assert!(svg.contains("<svg"));
        assert!(matches!(
            InApp.render_svg("not a diagram {{{", false),
            Err(MermaidError::Invalid(_))
        ));
    }

    #[test]
    fn file_urls() {
        assert_eq!(file_url(Path::new("C:\\t\\a.svg")), "file:///C:/t/a.svg");
        assert_eq!(file_url(Path::new("/tmp/a.svg")), "file:///tmp/a.svg");
    }

    #[test]
    fn image_formats_from_type_or_bytes() {
        assert_eq!(image_format(Some("image/png"), b""), Some(ImageFormat::Png));
        assert_eq!(
            image_format(None, b"\xFF\xD8\xFF\xE0"),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(
            image_format(None, b"<svg xmlns='x'/>"),
            Some(ImageFormat::Svg)
        );
        assert_eq!(image_format(Some("text/html"), b"<html>"), None);
    }

    #[test]
    fn only_web_images_go_through_the_engine() {
        let images = RemoteImages::new(
            pabrica_core::fixtures::FakeEngine::start(),
            "ado:work".into(),
        );
        assert!(matches!(
            images.source("https://tfs.example.com/_apis/wit/attachments/1"),
            ImageSource::Custom(_)
        ));
        assert!(matches!(
            images.source("data/plan.png"),
            ImageSource::Resource(_)
        ));
    }
}
