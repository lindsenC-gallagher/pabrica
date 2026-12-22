//! Avatars on comment cards: the GitHub picture through `web.icon` (no sign-in, `network.proxy`),
//! cached for the run, else an initials circle.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};

use super::DetailPane;

/// The picture GitHub serves for `login`: `None` for a bot (its login may name someone else's
/// account), for other hosts (their avatars need a sign-in), or for an odd login.
pub fn avatar_url(provider: &str, login: &str, is_bot: bool) -> Option<String> {
    let host = provider.strip_prefix("github:")?;
    let plain = login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (!is_bot && plain && !login.is_empty()).then(|| format!("https://{host}/{login}.png?size=64"))
}

/// Up to two letters for the fallback circle: "Ada Lovelace" is "AL", "lindsen-c" is "LC".
pub fn initials(name: &str) -> String {
    let letters: String = name
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.'))
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "?".into()
    } else {
        letters
    }
}

/// A hue in 0..1 that stays the same for a name, so each person keeps a colour.
pub fn hue(name: &str) -> f32 {
    let h = name.bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    });
    (h % 360) as f32 / 360.0
}

enum Slot<T> {
    Loading,
    Ready(T),
    Failed,
}

/// Pictures by URL. A failed one is not fetched again this run.
pub struct AvatarCache<T> {
    slots: HashMap<String, Slot<T>>,
}

impl<T: Clone> Default for AvatarCache<T> {
    fn default() -> Self {
        Self {
            slots: HashMap::new(),
        }
    }
}

impl<T: Clone> AvatarCache<T> {
    /// The picture once loaded, and whether the caller should start the one fetch for it.
    pub fn get(&mut self, url: &str) -> (Option<T>, bool) {
        match self.slots.get(url) {
            Some(Slot::Ready(v)) => (Some(v.clone()), false),
            Some(Slot::Loading | Slot::Failed) => (None, false),
            None => {
                self.slots.insert(url.to_owned(), Slot::Loading);
                (None, true)
            }
        }
    }

    pub fn put(&mut self, url: String, value: Option<T>) {
        let slot = value.map_or(Slot::Failed, Slot::Ready);
        self.slots.insert(url, slot);
    }
}

type Picture = Arc<gpui::Image>;

static CACHE: LazyLock<Mutex<AvatarCache<Picture>>> = LazyLock::new(Default::default);

/// A round avatar `size` px across: the picture at `url` once loaded, initials until then.
pub(super) fn avatar(
    pane: &DetailPane,
    name: &str,
    url: Option<String>,
    size: f32,
    cx: &Context<DetailPane>,
) -> AnyElement {
    let (picture, fetch) = match (&url, CACHE.lock()) {
        (Some(u), Ok(mut c)) => c.get(u),
        _ => (None, false),
    };
    if let Some(p) = picture {
        return gpui::img(p)
            .size(px(size))
            .flex_shrink_0()
            .rounded_full()
            .into_any_element();
    }
    if let (true, Some(url)) = (fetch, url) {
        let engine = pane.engine.clone();
        cx.spawn(async move |this, cx| {
            let image = crate::webview::fetch_icon(engine, url.clone())
                .await
                .map(|(format, b)| Arc::new(gpui::Image::from_bytes(format, b)));
            if let Ok(mut c) = CACHE.lock() {
                c.put(url, image);
            }
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(gpui::hsla(hue(name), 0.45, 0.45, 1.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 0.42))
        .text_color(gpui::white())
        .child(initials(name))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_people_get_a_picture_url_and_bots_and_other_hosts_do_not() {
        assert_eq!(
            avatar_url("github:github.com", "octo-cat", false).as_deref(),
            Some("https://github.com/octo-cat.png?size=64")
        );
        assert_eq!(
            avatar_url("github:ghe.corp", "ada", false).as_deref(),
            Some("https://ghe.corp/ada.png?size=64")
        );
        assert_eq!(avatar_url("github:github.com", "sonarcloud", true), None);
        assert_eq!(avatar_url("github:github.com", "x/../y", false), None);
        assert_eq!(avatar_url("github:github.com", "", false), None);
        assert_eq!(avatar_url("ado:corp", "Ada Lovelace", false), None);
    }

    #[test]
    fn initials_take_two_letters_from_names_and_logins() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("lindsen-c"), "LC");
        assert_eq!(initials("octocat"), "O");
        assert_eq!(initials("dependabot[bot]"), "D");
        assert_eq!(initials(""), "?");
        assert_eq!(hue("ada"), hue("ada"));
        assert!((0.0..1.0).contains(&hue("someone")));
    }

    #[test]
    fn the_cache_fetches_each_url_once_and_keeps_failures() {
        let mut c = AvatarCache::<u8>::default();
        assert_eq!(c.get("a"), (None, true), "first look starts the fetch");
        assert_eq!(c.get("a"), (None, false), "a second look waits for it");
        c.put("a".into(), Some(7));
        assert_eq!(c.get("a"), (Some(7), false));
        c.put("b".into(), None);
        assert_eq!(
            c.get("b"),
            (None, false),
            "a failed fetch is not tried again"
        );
    }
}
