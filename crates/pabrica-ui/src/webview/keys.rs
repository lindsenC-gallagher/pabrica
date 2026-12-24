//! Vim-style keys in the web view, like the Vimium extension: an init script injected into
//! every page. Vimium itself is a multi-file extension built on `chrome.*` APIs, so it cannot
//! run as a page script; this is a small script of our own on the same key set.

use pabrica_config::WebKeysConfig;
use serde_json::{Map, Value, json};

/// Every key the script knows, with what it does.
pub const KEYS: &[(&str, &str)] = &[
    ("f", "Show link hints; type a hint to click it"),
    ("j", "Scroll down"),
    ("k", "Scroll up"),
    ("gg", "Go to the top"),
    ("G", "Go to the bottom"),
    ("H", "Go back"),
    ("L", "Go forward"),
    ("/", "Find on the page"),
    ("yy", "Copy the page's URL"),
    ("x", "Close the tab"),
    ("d", "Half a page down"),
    ("u", "Half a page up"),
    ("ctrl-d", "Half a page down"),
    ("ctrl-u", "Half a page up"),
    ("ctrl-f", "A page down"),
    ("ctrl-b", "A page up"),
    ("space", "Open the Space menu, in vim style"),
];

/// Scrolls the page by `pages` screens, for the app's Ctrl+F, Ctrl+B, d and u while it has the keys.
pub fn scroll_script(pages: f32) -> String {
    format!("window.__pabricaKeys && window.__pabricaKeys.scroll({pages});")
}

/// Whether `host` is `site` or one of its subdomains.
pub fn on_site(host: &str, site: &str) -> bool {
    let (host, site) = (host.to_ascii_lowercase(), site.trim().to_ascii_lowercase());
    !site.is_empty() && (host == site || host.ends_with(&format!(".{site}")))
}

/// The keys that work on `host`: none when they are off there, else all but the ones turned
/// off everywhere or on that site.
pub fn active_keys(cfg: &WebKeysConfig, host: &str) -> Vec<&'static str> {
    if !cfg.enabled || cfg.off_sites.iter().any(|s| on_site(host, s)) {
        return Vec::new();
    }
    let off_here: Vec<&String> = cfg
        .site_off_keys
        .iter()
        .filter(|(site, _)| on_site(host, site))
        .flat_map(|(_, keys)| keys)
        .collect();
    KEYS.iter()
        .map(|(k, _)| *k)
        .filter(|k| !cfg.off_keys.iter().any(|o| o == k) && !off_here.iter().any(|o| o == k))
        .collect()
}

/// What the script needs: the keys for any site, and for each configured site its own list.
/// The page picks the longest configured site its host is on.
pub fn script_config(cfg: &WebKeysConfig, vim: bool) -> Value {
    let active_keys = |cfg: &WebKeysConfig, host: &str| {
        let mut keys = active_keys(cfg, host);
        // Only vim style has a Space menu; else Space is the page's.
        keys.retain(|k| vim || *k != "space");
        keys
    };
    let sites: Map<String, Value> = cfg
        .off_sites
        .iter()
        .chain(cfg.site_off_keys.keys())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let keys = active_keys(cfg, &s);
            (s, json!(keys))
        })
        .collect();
    json!({ "keys": active_keys(cfg, ""), "sites": sites })
}

/// Whether the keys are on for `host` as a whole.
pub fn site_on(cfg: &WebKeysConfig, host: &str) -> bool {
    cfg.enabled && !cfg.off_sites.iter().any(|s| on_site(host, s))
}

/// `off_sites` with `host` turned on or off.
pub fn toggle_site(cfg: &WebKeysConfig, host: &str) -> Vec<String> {
    if site_on(cfg, host) {
        let mut sites = cfg.off_sites.clone();
        sites.push(host.to_ascii_lowercase());
        sites
    } else {
        cfg.off_sites
            .iter()
            .filter(|s| !on_site(host, s))
            .cloned()
            .collect()
    }
}

/// `site_off_keys` with `key` turned on or off for `host`: on clears it from every entry the
/// host is on, off adds it under the host itself.
pub fn toggle_site_key(
    cfg: &WebKeysConfig,
    host: &str,
    key: &str,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut map = cfg.site_off_keys.clone();
    let off_here = map
        .iter()
        .any(|(site, keys)| on_site(host, site) && keys.iter().any(|k| k == key));
    if off_here {
        for (site, keys) in map.iter_mut() {
            if on_site(host, site) {
                keys.retain(|k| k != key);
            }
        }
    } else {
        map.entry(host.to_ascii_lowercase())
            .or_default()
            .push(key.to_owned());
    }
    map
}

/// The init script, with `cfg` built in.
pub fn script(cfg: &WebKeysConfig, vim: bool) -> String {
    SCRIPT.replace("__PABRICA_KEYS__", &script_config(cfg, vim).to_string())
}

/// Hands new settings to an open page.
pub fn update_script(cfg: &WebKeysConfig, vim: bool) -> String {
    format!(
        "window.__pabricaKeys && window.__pabricaKeys.set({});",
        script_config(cfg, vim)
    )
}

/// The app's own actions that a key in the page runs, as `pabrica::` names.
pub const APP_ACTIONS: [&str; 5] = [
    "pabrica::AskClaude",
    "pabrica::TogglePrPane",
    "pabrica::ToggleWebKeys",
    "pabrica::FocusPaneLeft",
    "pabrica::FocusPaneRight",
];

/// The keys in the page for [`APP_ACTIONS`], as the page script spells them. A page can only
/// spare a key held with Ctrl or Alt, so a leader path or a plain key falls back to the default.
pub fn app_keys(keys: &crate::keymap::ActiveKeys) -> Value {
    let chord = |k: &str| {
        let k = gpui::Keystroke::parse_with_os(k, gpui::OperatingSystem::Windows).ok()?;
        let m = k.modifiers;
        let held = |on: bool, name: &'static str| if on { name } else { "" };
        (m.control || m.alt).then(|| {
            let (c, a, s) = (
                held(m.control, "ctrl-"),
                held(m.alt, "alt-"),
                held(m.shift, "shift-"),
            );
            format!("{c}{a}{s}{}", k.key)
        })
    };
    let vim = match keys.vim() {
        true => crate::keymap::VIM_SHORTCUTS,
        false => &[],
    };
    let map: Map<String, Value> = (crate::keymap::SHORTCUTS.iter())
        .chain(vim)
        .filter_map(|s| {
            let name = (s.action)().name();
            let name = APP_ACTIONS.iter().find(|n| **n == name)?;
            let key = chord(&keys.keys(s)).or_else(|| chord(s.keys))?;
            Some((key, json!(name)))
        })
        .collect();
    Value::Object(map)
}

/// The keys in the page for the action `name`. A page can post the message itself, so the pane
/// asks for proof that one of them was pressed.
pub fn app_chords(keys: &crate::keymap::ActiveKeys, name: &str) -> Vec<String> {
    let map = app_keys(keys);
    (map.as_object().into_iter().flatten())
        .filter(|(_, n)| *n == name)
        .map(|(chord, _)| chord.clone())
        .collect()
}

/// The key in the page for the action `name`, as people write it.
pub fn app_key_label(keys: &crate::keymap::ActiveKeys, name: &str) -> Option<String> {
    let map = app_keys(keys);
    let (key, _) = map.as_object()?.iter().find(|(_, n)| *n == name)?;
    Some(crate::keymap::display_keys(key))
}

/// An init script of its own, so these work on every site, with the vim keys on or off.
pub fn app_script(keys: &crate::keymap::ActiveKeys) -> String {
    APP_SCRIPT.replace("__APP_KEYS__", &app_keys(keys).to_string())
}

/// Hands changed keys to an open page.
pub fn app_update_script(keys: &crate::keymap::ActiveKeys) -> String {
    format!(
        "window.__pabricaApp && window.__pabricaApp.set({});",
        app_keys(keys)
    )
}

const APP_SCRIPT: &str = r#"(() => {
  if (window.top !== window || window.__pabricaApp) return;
  let keys = __APP_KEYS__;
  window.addEventListener('keydown', e => {
    if (!e.isTrusted || e.isComposing || e.metaKey) return;
    const k = (e.ctrlKey ? 'ctrl-' : '') + (e.altKey ? 'alt-' : '') + (e.shiftKey ? 'shift-' : '') + e.key.toLowerCase();
    if (!Object.hasOwn(keys, k)) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (!e.repeat) window.ipc.postMessage(JSON.stringify({ kind: 'app', action: keys[k] }));
  }, true);
  window.__pabricaApp = { set: k => { keys = k; } };
})();"#;

const SCRIPT: &str = r#"(() => {
  if (window.top !== window || window.__pabricaKeys) return;
  let cfg = __PABRICA_KEYS__;
  const HINT_CHARS = 'sadfjklewcmpgh';
  const post = m => window.ipc.postMessage(JSON.stringify(m));
  const stop = e => { e.preventDefault(); e.stopImmediatePropagation(); };
  const keysHere = () => {
    const h = location.hostname.toLowerCase();
    let best = null;
    for (const s of Object.keys(cfg.sites)) {
      if ((h === s || h.endsWith('.' + s)) && (best === null || s.length > best.length)) best = s;
    }
    return best === null ? cfg.keys : cfg.sites[best];
  };
  const typing = el => {
    if (!el) return false;
    if (el.isContentEditable) return true;
    if (el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') return true;
    if (el.tagName !== 'INPUT') return false;
    return !/^(button|checkbox|radio|submit|reset|image|range|color|file)$/i.test(el.type);
  };
  const deepActive = () => {
    let a = document.activeElement;
    while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
    return a;
  };
  const scroller = () => {
    let el = document.elementFromPoint(innerWidth / 2, innerHeight / 2);
    for (; el && el !== document.body && el !== document.documentElement; el = el.parentElement) {
      const o = getComputedStyle(el).overflowY;
      if ((o === 'auto' || o === 'scroll' || o === 'overlay') && el.scrollHeight > el.clientHeight) return el;
    }
    return document.scrollingElement || document.documentElement;
  };
  const scroll = pages => scroller().scrollBy({ top: pages * innerHeight });
  let hints = null;
  const endHints = () => { if (hints) hints.box.remove(); hints = null; };
  const labels = n => {
    const k = HINT_CHARS.length;
    let len = 1;
    while (Math.pow(k, len) < n) len++;
    const out = [];
    for (let i = 0; i < n; i++) {
      let s = '', v = i;
      for (let j = 0; j < len; j++) { s = HINT_CHARS[v % k] + s; v = Math.floor(v / k); }
      out.push(s);
    }
    return out;
  };
  const clickable = 'a[href], button, input:not([type=hidden]), select, textarea, summary, [role=button], [role=link], [role=tab], [role=menuitem], [role=checkbox], [onclick], [contenteditable=""], [contenteditable=true], [tabindex]:not([tabindex="-1"])';
  const showHints = () => {
    const els = [...document.querySelectorAll(clickable)].filter(el => {
      const r = el.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0 || r.bottom < 0 || r.right < 0 || r.top > innerHeight || r.left > innerWidth) return false;
      const s = getComputedStyle(el);
      return s.visibility !== 'hidden' && s.display !== 'none';
    });
    // The AB# numbers on a GitHub page, which are not elements (`work_items.js`).
    els.push(...(window.__pabricaWorkItems?.spots() ?? []));
    if (!els.length) return;
    const box = document.createElement('div');
    box.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647';
    const items = labels(els.length).map((label, i) => {
      const r = els[i].getBoundingClientRect();
      const span = document.createElement('span');
      span.textContent = label.toUpperCase();
      span.style.cssText = `position:fixed;left:${Math.max(0, r.left)}px;top:${Math.max(0, r.top)}px;` +
        'font:bold 11px/1.2 monospace;padding:1px 3px;border-radius:3px;color:#302505;' +
        'background:linear-gradient(#fff785,#ffc542);border:1px solid #c38a22;box-shadow:0 2px 4px rgba(0,0,0,.3)';
      box.appendChild(span);
      return { label, el: els[i], span };
    });
    (document.body || document.documentElement).appendChild(box);
    hints = { box, items, typed: '' };
  };
  const activate = el => {
    if (el.open instanceof Function) return el.open();
    if (typing(el) || el.tagName === 'SELECT') { el.focus(); return; }
    el.focus({ preventScroll: true });
    el.click();
  };
  const onHintKey = e => {
    stop(e);
    if (e.key === 'Escape') return endHints();
    if (e.key === 'Backspace') hints.typed = hints.typed.slice(0, -1);
    else if (e.key.length === 1) hints.typed += e.key.toLowerCase();
    else return;
    let left = 0, hit = null;
    for (const h of hints.items) {
      const on = h.label.startsWith(hints.typed);
      h.span.style.display = on ? '' : 'none';
      if (on) { left++; hit = h; }
    }
    if (left === 0) return endHints();
    if (left === 1 && hit.label === hints.typed) { endHints(); activate(hit.el); }
  };
  let bar = null;
  const showFind = () => {
    if (bar) { bar.focus(); return; }
    bar = document.createElement('input');
    bar.placeholder = 'Find on the page';
    bar.style.cssText = 'position:fixed;left:8px;bottom:8px;z-index:2147483647;width:280px;padding:4px 8px;' +
      'font:13px sans-serif;border:1px solid #888;border-radius:4px;background:#fff;color:#111';
    bar.addEventListener('keydown', e => {
      e.stopPropagation();
      if (e.key === 'Escape') { e.preventDefault(); bar.remove(); bar = null; }
      else if (e.key === 'Enter') { e.preventDefault(); window.find(bar.value, false, e.shiftKey, true); }
    });
    (document.body || document.documentElement).appendChild(bar);
    bar.focus();
  };
  const run = key => {
    post({ kind: 'key', key });
    const page = () => Math.max(60, innerHeight / 8);
    switch (key) {
      case 'f': return showHints();
      case 'j': return scroller().scrollBy({ top: page() });
      case 'k': return scroller().scrollBy({ top: -page() });
      case 'gg': return scroller().scrollTo({ top: 0 });
      case 'G': { const s = scroller(); return s.scrollTo({ top: s.scrollHeight }); }
      case 'H': return history.back();
      case 'L': return history.forward();
      case '/': return showFind();
      case 'yy': return post({ kind: 'copy', text: location.href });
      case 'x': return post({ kind: 'close' });
      case 'd': case 'ctrl-d': return scroll(0.5);
      case 'u': case 'ctrl-u': return scroll(-0.5);
      case 'ctrl-f': return scroll(0.9);
      case 'ctrl-b': return scroll(-0.9);
    }
  };
  let pending = '';
  let release = false;
  window.addEventListener('keydown', e => {
    // Ctrl+\ Ctrl+N gives the keys back to pabrica, as in its terminal; on any site, keys on or off.
    const ctrlOnly = e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey;
    if (release && ctrlOnly && e.key.toLowerCase() === 'n') { release = false; stop(e); return post({ kind: 'release' }); }
    if (!['Control', 'Shift', 'Alt', 'Meta'].includes(e.key)) release = ctrlOnly && e.code === 'Backslash';
    if (release) return stop(e);
    if (hints) return onHintKey(e);
    // Ctrl+F and Ctrl+B scroll a page as in vim, outside a text box.
    if (ctrlOnly && !e.isComposing && !typing(deepActive()) && !typing(e.composedPath()[0])) {
      const seq = 'ctrl-' + e.key.toLowerCase();
      if (/^ctrl-[dufb]$/.test(seq) && keysHere().includes(seq)) { pending = ''; stop(e); return run(seq); }
    }
    if (e.ctrlKey || e.altKey || e.metaKey || e.isComposing) { pending = ''; return; }
    if (e.key === 'Escape' || typing(deepActive()) || typing(e.composedPath()[0])) { pending = ''; return; }
    if (e.key.length !== 1) return;
    const keys = keysHere();
    // A checkbox needs its Space; a button has Enter too.
    if (e.key === ' ' && !e.shiftKey && keys.includes('space') && !/^(checkbox|radio)$/i.test(deepActive()?.type ?? '')) {
      pending = '';
      stop(e);
      if (!e.repeat) post({ kind: 'leader' });
      return;
    }
    for (const seq of pending ? [pending + e.key, e.key] : [e.key]) {
      if (keys.includes(seq)) { pending = ''; stop(e); run(seq); return; }
      if (keys.some(k => k.length === 2 && k !== seq && k.startsWith(seq))) { pending = seq; stop(e); return; }
    }
    pending = '';
  }, true);
  window.__pabricaKeys = { set: c => { cfg = c; pending = ''; }, scroll };
})();"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn cfg() -> WebKeysConfig {
        WebKeysConfig {
            enabled: true,
            off_sites: vec!["mail.example.com".into()],
            off_keys: vec!["x".into()],
            site_off_keys: BTreeMap::from([("github.com".into(), vec!["j".into(), "k".into()])]),
        }
    }

    #[test]
    fn keys_turn_off_globally_per_site_and_per_key() {
        let c = cfg();
        let any = active_keys(&c, "example.org");
        assert!(any.contains(&"f") && any.contains(&"gg") && !any.contains(&"x"));
        let gh = active_keys(&c, "gist.github.com");
        assert!(!gh.contains(&"j") && !gh.contains(&"k") && gh.contains(&"f"));
        assert!(active_keys(&c, "Mail.Example.com").is_empty());
        assert!(!active_keys(&c, "example.com").is_empty());
        let off = WebKeysConfig {
            enabled: false,
            ..cfg()
        };
        assert!(active_keys(&off, "example.org").is_empty());
        assert_eq!(
            active_keys(&WebKeysConfig::default(), "a.b").len(),
            KEYS.len()
        );
    }

    #[test]
    fn ask_claude_the_pr_pane_and_the_keys_menu_have_a_key_in_the_page_in_both_key_styles() {
        use crate::keymap::{ActiveKeys, KeymapStyle};
        let (ask, pr) = ("pabrica::AskClaude", "pabrica::TogglePrPane");
        let menu = "pabrica::ToggleWebKeys";
        for style in [KeymapStyle::Default, KeymapStyle::Vim] {
            let keys = ActiveKeys::resolve(&Default::default(), style).0;
            let mut want = json!({ "ctrl-j": ask, "ctrl-alt-r": pr, "ctrl-alt-k": menu });
            if style == KeymapStyle::Vim {
                want["ctrl-h"] = json!("pabrica::FocusPaneLeft");
                want["ctrl-l"] = json!("pabrica::FocusPaneRight");
            }
            assert_eq!(app_keys(&keys), want, "{style:?}");
            assert!(app_script(&keys).contains(&want.to_string()));
        }
        let mine = |k: &str| {
            let raw = BTreeMap::from([(ask.to_owned(), k.to_owned())]);
            app_keys(&ActiveKeys::resolve(&raw, KeymapStyle::Default).0)
        };
        assert_eq!(
            mine("alt-shift-q"),
            json!({ "alt-shift-q": ask, "ctrl-alt-r": pr, "ctrl-alt-k": menu })
        );
        // A plain key would be taken from the page's own text and keys.
        let plain = json!({ "ctrl-j": ask, "ctrl-alt-r": pr, "ctrl-alt-k": menu });
        assert_eq!(mine("q"), plain);
    }

    #[test]
    fn the_script_gets_a_list_per_configured_site() {
        let v = script_config(&cfg(), true);
        assert_eq!(v["sites"]["mail.example.com"], json!([]));
        let gh: Vec<&str> = v["sites"]["github.com"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!gh.contains(&"j") && !gh.contains(&"x") && gh.contains(&"yy"));
        let s = script(&cfg(), true);
        assert!(!s.contains("__PABRICA_KEYS__"));
        assert!(s.contains("\"mail.example.com\":[]"));
        assert!(update_script(&cfg(), true).starts_with("window.__pabricaKeys && "));
    }

    #[test]
    fn a_site_toggles_on_and_off() {
        let mut c = cfg();
        assert!(site_on(&c, "github.com"));
        c.off_sites = toggle_site(&c, "GitHub.com");
        assert_eq!(c.off_sites, ["mail.example.com", "github.com"]);
        assert!(!site_on(&c, "github.com"));
        c.off_sites = toggle_site(&c, "github.com");
        assert_eq!(c.off_sites, ["mail.example.com"]);
        // Turning a subdomain back on clears the parent site's entry that covered it.
        c.off_sites = toggle_site(&c, "inbox.mail.example.com");
        assert!(c.off_sites.is_empty());
    }

    #[test]
    fn one_key_toggles_on_one_site() {
        let mut c = WebKeysConfig::default();
        c.site_off_keys = toggle_site_key(&c, "GitHub.com", "x");
        assert!(
            !active_keys(&c, "gist.github.com").contains(&"x"),
            "x off on that site"
        );
        assert!(
            active_keys(&c, "example.com").contains(&"x"),
            "and only there"
        );
        c.site_off_keys = toggle_site_key(&c, "gist.github.com", "x");
        assert!(c.site_off_keys["github.com"].is_empty(), "x back on");
    }
}
