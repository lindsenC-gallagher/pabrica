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
        Hourglass,
        Cloud,
        ShipWheel,
        Maximize2,
        Minimize2,
        Folder,
        Keyboard,
        KeyboardOff,
        FolderOpen,
        File,
        FileText,
        FileCode,
        FileBraces,
        FileCog,
        FileImage,
        FileLock,
        FileTerminal,
        CircleQuestionMark,
        OctagonX,
        Trash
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

#[cfg(test)]
mod every_icon {
    use super::*;

    /// An icon missing from `ExtraIcons` draws nothing, which hid the k8s and AWS lights.
    #[test]
    fn every_kit_icon_the_source_names_loads() {
        let names: std::collections::HashMap<String, gpui_kit_assets::IconName> =
            gpui_kit_assets::IconName::ALL
                .iter()
                .map(|i| (format!("{i:?}"), *i))
                .collect();
        let mut dirs = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut seen = 0;
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                // Windows has no font of that name: it draws a proportional one.
                let generic = concat!("font_family(\"mono", "space\")");
                assert!(!text.contains(generic), "{} names no font", p.display());
                for part in text.split("gpui_kit_assets::IconName::").skip(1) {
                    let name: String = part.chars().take_while(|c| c.is_alphanumeric()).collect();
                    let Some(&icon) = names.get(&name) else {
                        continue;
                    };
                    let bytes = Assets.load(&icon.path()).ok().flatten();
                    assert!(
                        bytes.is_some(),
                        "{name} in {} is not registered",
                        p.display()
                    );
                    seen += 1;
                }
            }
        }
        assert!(seen > 5);
    }
}
