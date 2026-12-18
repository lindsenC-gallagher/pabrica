//! The icon SVGs the app draws: gpui-component's default set plus the extra Lucide icons
//! pabrica uses. Lucide icons are ISC licensed; see `LICENSE-LUCIDE` in this crate.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

gpui_kit_assets::icon_assets!(
    ExtraIcons,
    [
        Factory,
        Pin,
        PinOff,
        AtSign,
        Hand,
        GitPullRequest,
        SlidersHorizontal,
        Container,
        SquareArrowOutUpRight,
        SquareKanban,
        Hourglass
    ]
);

/// The default component icons with pabrica's extras on top.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Ok(Some(bytes)) = ExtraIcons.load(path) {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit_assets::IconName;

    #[test]
    fn pin_icons_and_default_icons_both_load() {
        for icon in [
            IconName::Factory,
            IconName::Pin,
            IconName::PinOff,
            IconName::AtSign,
            IconName::Hand,
            IconName::GitPullRequest,
            IconName::SlidersHorizontal,
            IconName::Container,
            IconName::Search,
        ] {
            let bytes = Assets.load(&icon.path()).unwrap().unwrap();
            assert!(bytes.starts_with(b"<svg"), "{}", icon.path());
        }
    }
}
