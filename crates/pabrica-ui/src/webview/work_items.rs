//! `AB#1234` on a GitHub page opens its work item. The page is untrusted: it may only name a
//! number, and the address comes from the config.

use serde_json::Value;

/// What a work item's number is added to: `<server>/<project>/_workitems/edit/`. With several
/// Azure DevOps accounts it is the first, as for every other bare `AB#`: no repo is tied to one.
pub fn base(config: &Value) -> Option<String> {
    let account = config.pointer("/integrations/ado/0")?;
    let text = |key: &str| Some(account.get(key)?.as_str()?.trim()).filter(|t| !t.is_empty());
    let server = text("base_url").filter(|u| super::web_scheme(u))?;
    Some(format!(
        "{}/{}/_workitems/edit/",
        server.trim_end_matches('/'),
        path_segment(text("project")?)
    ))
}

fn path_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b if b.is_ascii_alphanumeric() => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// The number a page sent: 1 to 9 digits and nothing else.
pub fn number(text: &str) -> Option<u32> {
    let ok = (1..=9).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| text.parse().ok()).flatten().filter(|n| *n > 0)
}

/// The page script, for the address `base`; it does nothing on a page that is not on one of `hosts`.
pub fn script(hosts: &[String], base: &str) -> String {
    include_str!("work_items.js")
        .replace("/*HOSTS*/", &Value::from(hosts).to_string())
        .replace("/*BASE*/", &Value::from(base).to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::{LinkPolicy, PageMessage};
    use super::*;

    #[test]
    fn a_page_may_only_name_a_number() {
        let sent = |id: Value| {
            PageMessage::parse(&json!({ "kind": "pabrica.workitem", "id": id }).to_string())
        };
        assert_eq!(sent(json!("1234")), Some(PageMessage::WorkItem(1234)));
        assert_eq!(
            sent(json!("999999999")),
            Some(PageMessage::WorkItem(999_999_999))
        );
        for bad in [
            "",
            "0",
            "-1",
            "+1",
            " 1",
            "1 ",
            "12a",
            "1/2",
            "../1",
            "1?x=1",
            "1#a",
            "\u{0661}",
            "1234567890",
            "https://evil.example/1",
        ] {
            assert_eq!(sent(json!(bad)), None, "{bad:?}");
        }
        for bad in [json!(1234), json!(null), json!(["1"]), json!({ "id": "1" })] {
            assert_eq!(sent(bad.clone()), None, "{bad}");
        }
    }

    #[test]
    fn the_address_comes_from_the_first_azure_devops_account() {
        let ado = |accounts: Value| json!({ "integrations": { "ado": accounts } });
        let two = ado(json!([
            { "id": "a", "base_url": "https://tfs.example.com/tfs/Main/", "project": "Door Kit" },
            { "id": "b", "base_url": "https://dev.azure.com/acme", "project": "Other" },
        ]));
        let want = "https://tfs.example.com/tfs/Main/Door%20Kit/_workitems/edit/";
        assert_eq!(
            LinkPolicy::from_config(&two).work_items.as_deref(),
            Some(want)
        );
        for none in [
            json!({}),
            ado(json!([])),
            ado(json!([{ "base_url": "", "project": "P" }])),
            ado(json!([{ "base_url": "https://tfs.example.com", "project": " " }])),
            ado(json!([{ "base_url": "file:///c:/x", "project": "P" }])),
        ] {
            assert_eq!(base(&none), None, "{none}");
        }
    }

    #[test]
    fn only_github_pages_get_the_links() {
        let c = json!({ "integrations": {
            "github": [{ "id": "g", "host": "ghe.corp.example" }],
            "gitlab": [{ "id": "l", "base_url": "https://gitlab.com" }],
        } });
        let hosts = LinkPolicy::from_config(&c).github_hosts;
        assert_eq!(hosts, ["github.com", "ghe.corp.example"]);
        assert_eq!(LinkPolicy::default().github_hosts, ["github.com"]);
        let from = |url: &str| crate::prs::on_github(url, &hosts);
        assert!(from("https://github.com/example/doors/pull/1"));
        assert!(from("https://ghe.corp.example/x"));
        for other in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://github.com@evil.example/x",
            "https://gist.github.com/x",
            "https://gitlab.com/x",
        ] {
            assert!(!from(other), "{other}");
        }
        assert!(
            script(&hosts, "https://tfs.example.com/")
                .contains(r#"!["github.com","ghe.corp.example"].includes("#)
        );
    }

    /// `cargo test -p pabrica-ui the_work_item_script -- --ignored`
    #[test]
    #[ignore = "starts a browser"]
    fn the_work_item_script_links_text_in_a_browser() {
        let page = include_str!("work_items_test.html")
            .replace(
                "/*KEYS*/",
                &super::super::keys::script(&Default::default(), true),
            )
            .replace(
                "/*SCRIPT*/",
                &script(
                    &["127.0.0.1".into()],
                    "https://tfs.example.com/tfs/Main/Doors/_workitems/edit/",
                ),
            );
        assert_eq!(
            super::super::edge_test::run(page, "/example/doors/pull/7").as_deref(),
            Ok("all good")
        );
    }
}
