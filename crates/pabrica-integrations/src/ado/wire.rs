//! Azure DevOps REST shapes and the pure helpers that read them.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use pabrica_core::{EntityRef, PrRef, ProviderId, Timestamp, WorkItemField, WorkItemRef};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConnectionData {
    pub authenticated_user: AdoUser,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdoUser {
    pub id: String,
    #[serde(default)]
    pub provider_display_name: Option<String>,
    #[serde(default)]
    pub properties: Value,
}

impl AdoUser {
    /// `sam@example.com` in the cloud, `EXAMPLE\sam` on-prem.
    pub fn account(&self) -> Option<String> {
        self.properties
            .pointer("/Account/$value")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WiqlResult {
    #[serde(default)]
    pub work_items: Vec<WiqlRef>,
}

#[derive(Deserialize)]
pub(super) struct WiqlRef {
    pub id: u64,
}

/// A work item search answer; field names are lower case and every value is a string.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SearchResults {
    #[serde(default)]
    pub results: Vec<SearchResult>,
    /// Not 0 while the index is built or the request is not supported.
    #[serde(default)]
    pub info_code: i32,
}

#[derive(Deserialize)]
pub(super) struct SearchResult {
    #[serde(default)]
    pub fields: Map<String, Value>,
}

impl SearchResult {
    pub fn id(&self) -> Option<u64> {
        self.fields.get("system.id")?.as_str()?.parse().ok()
    }
}

/// A batch: with `errorPolicy=omit` a missing or hidden id comes back as `null`.
#[derive(Deserialize)]
pub(super) struct ItemList {
    #[serde(default)]
    pub value: Vec<Option<WorkItem>>,
}

#[derive(Clone, Deserialize)]
pub(super) struct WorkItem {
    pub id: u64,
    pub rev: u32,
    #[serde(default)]
    pub fields: Map<String, Value>,
    #[serde(default)]
    pub relations: Vec<Relation>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Relation {
    pub rel: String,
    pub url: String,
    #[serde(default)]
    pub attributes: Map<String, Value>,
}

/// The comments list. The 5.0 (`preview.2`) shape keys comments by revision, with
/// `revisedBy` / `revisedDate`, and its samples call the list `value`.
#[derive(Deserialize)]
pub(super) struct CommentList {
    #[serde(default, alias = "value")]
    pub comments: Vec<AdoComment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdoComment {
    #[serde(alias = "revision")]
    pub id: u64,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default, alias = "revisedBy")]
    pub created_by: Value,
    #[serde(alias = "revisedDate")]
    pub created_date: Timestamp,
    #[serde(default)]
    pub is_deleted: bool,
}

/// A person as ADO sends it: an identity object (5.0+) or `Name <DOMAIN\user>` (older).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Person {
    pub display: String,
    pub unique: Option<String>,
    pub id: Option<String>,
}

pub(super) fn person(v: &Value) -> Option<Person> {
    match v {
        Value::Object(o) => {
            let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned);
            Some(Person {
                display: s("displayName").or_else(|| s("uniqueName"))?,
                unique: s("uniqueName"),
                id: s("id"),
            })
        }
        Value::String(s) if !s.is_empty() => Some(match s.rsplit_once(" <") {
            Some((name, rest)) => Person {
                display: name.to_owned(),
                unique: Some(rest.trim_end_matches('>').to_owned()),
                id: None,
            },
            None => Person {
                display: s.clone(),
                ..Person::default()
            },
        }),
        _ => None,
    }
}

impl WorkItem {
    pub fn str(&self, field: &str) -> Option<&str> {
        self.fields
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    pub fn changed_at(&self) -> Option<Timestamp> {
        self.str("System.ChangedDate")?.parse().ok()
    }

    pub fn comment_count(&self) -> Option<u64> {
        self.fields.get("System.CommentCount")?.as_u64()
    }

    /// Every field flattened to text, plus the link set, minus bookkeeping fields that move on
    /// every save. Two of these diff into the changed field names.
    pub fn watched_fields(&self) -> BTreeMap<String, String> {
        const NOISE: &[&str] = &[
            "System.Rev",
            "System.ChangedDate",
            "System.ChangedBy",
            "System.AuthorizedDate",
            "System.AuthorizedAs",
            "System.RevisedDate",
            "System.Watermark",
            "System.PersonId",
        ];
        let mut out: BTreeMap<String, String> = self
            .fields
            .iter()
            .filter(|(k, _)| !NOISE.contains(&k.as_str()))
            .map(|(k, v)| {
                let text = match v {
                    Value::String(s) => s.clone(),
                    Value::Object(_) => person(v)
                        .map(|p| p.unique.unwrap_or(p.display))
                        .unwrap_or_else(|| v.to_string()),
                    other => other.to_string(),
                };
                (k.clone(), text)
            })
            .collect();
        if !self.relations.is_empty() {
            let mut links: Vec<String> = self
                .relations
                .iter()
                .map(|r| format!("{} {}", r.rel, r.url))
                .collect();
            links.sort();
            out.insert("System.Links".into(), links.join("\n"));
        }
        out
    }
}

/// Field names whose values differ between two `watched_fields` maps.
pub(super) fn changed_fields(
    old: &BTreeMap<String, String>,
    new: &BTreeMap<String, String>,
) -> Vec<String> {
    let keys: std::collections::BTreeSet<&String> = old
        .keys()
        .chain(new.keys())
        .filter(|k| old.get(*k) != new.get(*k))
        .collect();
    keys.into_iter().cloned().collect()
}

pub use pabrica_core::WorkItemLink;

/// The Details group fields in TFS form order. `*.FixedIn` covers custom "Fixed In" fields.
const DETAILS: &[(&str, &str)] = &[
    ("Microsoft.VSTS.Common.Priority", "Priority"),
    ("Microsoft.VSTS.Common.Severity", "Severity"),
    ("Microsoft.VSTS.Scheduling.StoryPoints", "Story Points"),
    ("Microsoft.VSTS.Scheduling.Effort", "Effort"),
    ("Microsoft.VSTS.Scheduling.Size", "Size"),
    (
        "Microsoft.VSTS.Scheduling.OriginalEstimate",
        "Original Estimate",
    ),
    ("Microsoft.VSTS.Scheduling.RemainingWork", "Remaining Work"),
    ("Microsoft.VSTS.Scheduling.CompletedWork", "Completed Work"),
    ("Microsoft.VSTS.Common.Activity", "Activity"),
    ("Microsoft.VSTS.Common.ValueArea", "Value Area"),
    ("Microsoft.VSTS.Common.Risk", "Risk"),
    ("System.Tags", "Tags"),
    ("Microsoft.VSTS.Build.FoundIn", "Found In"),
    ("*.FixedIn", "Fixed In"),
    ("Microsoft.VSTS.Build.IntegrationBuild", "Integrated In"),
];

/// A field value as the form shows it: `3` not `3.0`, a person by name. Empty gives `None`.
fn field_text(v: &Value) -> Option<String> {
    let s = match v {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        Value::Bool(b) => if *b { "Yes" } else { "No" }.to_owned(),
        Value::Object(_) => person(v)?.display,
        _ => return None,
    };
    (!s.is_empty()).then_some(s)
}

/// The Details group of `fields`: only the fields the item has a value for.
pub(super) fn details(fields: &Map<String, Value>) -> Vec<WorkItemField> {
    DETAILS
        .iter()
        .filter_map(|(name, label)| {
            let v = match name.strip_prefix('*') {
                Some(suffix) => fields
                    .iter()
                    .find(|(k, _)| k.ends_with(suffix))
                    .map(|(_, v)| v),
                None => fields.get(*name),
            }?;
            Some(WorkItemField {
                label: (*label).to_owned(),
                value: field_text(v)?,
            })
        })
        .collect()
}

static WI_API_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)/_apis/wit/workItems/(\d+)$").expect("constant regex"));
static GITHUB_PR_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https?://([^/]+)/([^/\s]+/[^/\s]+)/pull/(\d+)").expect("constant regex")
});

/// The id in a relation URL such as `.../_apis/wit/workItems/42`.
pub(super) fn related_id(url: &str) -> Option<u64> {
    WI_API_URL.captures(url)?.get(1)?.as_str().parse().ok()
}

/// A GitHub PR from a hyperlink such as `https://github.com/acme/web/pull/7`.
pub(super) fn github_pr(url: &str) -> Option<PrRef> {
    let c = GITHUB_PR_URL.captures(url)?;
    Some(PrRef {
        provider: ProviderId::from(format!("github:{}", &c[1])),
        repo: c[2].to_owned(),
        number: c[3].parse().ok()?,
    })
}

pub(super) fn link(rel: &Relation, project: &str, provider: &ProviderId) -> WorkItemLink {
    let attr_name = rel.attributes.get("name").and_then(Value::as_str);
    let name = match rel.rel.as_str() {
        "System.LinkTypes.Hierarchy-Reverse" => "Parent",
        "System.LinkTypes.Hierarchy-Forward" => "Child",
        "System.LinkTypes.Related" => "Related",
        "Hyperlink" => "Hyperlink",
        other => attr_name.unwrap_or(other),
    }
    .to_owned();
    let target = match related_id(&rel.url) {
        Some(id) => Some(EntityRef::WorkItem(WorkItemRef {
            provider: provider.clone(),
            project: project.to_owned(),
            id,
        })),
        None => github_pr(&rel.url).map(EntityRef::Pr),
    };
    WorkItemLink {
        name,
        url: rel.url.clone(),
        target,
    }
}

static EDIT_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)/_workitems/edit/(\d+)").expect("constant regex"));
static BARE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:AB)?#?(\d+)\s*$").expect("constant regex"));
static AB_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bAB#(\d+)\b").expect("constant regex"));

/// The work item id in pasted text: `1234`, `#1234`, `AB#1234` or an `_workitems/edit/1234` URL.
pub fn parse_work_item_id(input: &str) -> Option<u64> {
    EDIT_URL
        .captures(input)
        .or_else(|| BARE_ID.captures(input))?
        .get(1)?
        .as_str()
        .parse()
        .ok()
}

/// Every `AB#1234` in a PR title or body, in order, without repeats.
pub fn ab_refs(text: &str) -> Vec<u64> {
    let mut out = Vec::new();
    for id in AB_REF
        .captures_iter(text)
        .filter_map(|c| c[1].parse::<u64>().ok())
    {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

static MENTION_ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<a\b[^>]*data-vss-mention="[^"]*"[^>]*>(.*?)</a>"#).expect("constant regex")
});

/// ADO rich text to markdown. Mention anchors become plain `@Name` text.
pub fn html_to_markdown(html: &str) -> String {
    let html = MENTION_ANCHOR.replace_all(html, "$1");
    match htmd::convert(html.as_ref()) {
        Ok(md) => md.trim().to_owned(),
        Err(_) => html.trim().to_owned(),
    }
}

/// True when comment HTML mentions this identity: by id in a mention anchor, or by `@Name`.
pub(super) fn mentions(html: &str, user_id: Option<&str>, names: &[&str]) -> bool {
    let lower = html.to_lowercase();
    if let Some(id) = user_id.filter(|s| !s.is_empty()) {
        let id = id.to_lowercase();
        let by_id = lower.match_indices("data-vss-mention=\"").any(|(i, m)| {
            lower[i + m.len()..]
                .split('"')
                .next()
                .is_some_and(|v| v.contains(&id))
        });
        if by_id {
            return true;
        }
    }
    names
        .iter()
        .filter(|n| !n.is_empty())
        .any(|n| lower.contains(&format!("@{}", n.to_lowercase())))
}

/// Escapes a value for a single-quoted WIQL string.
pub(super) fn wiql_str(s: &str) -> String {
    s.replace('\'', "''")
}

/// Closed-ish states across the Agile, Scrum, CMMI and Basic processes.
pub(super) fn is_closed_state(state: &str) -> bool {
    matches!(
        state.to_ascii_lowercase().as_str(),
        "closed" | "done" | "removed" | "completed" | "cut"
    )
}

/// Comment HTML without its person mentions, so a mention of someone called Claude is not an `@claude` ask.
pub(super) fn without_person_mentions(html: &str) -> String {
    let lower = html.to_lowercase();
    let mut out = String::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<a ").map(|i| at + i) {
        let Some(close) = lower[start..].find("</a>").map(|i| start + i + 4) else {
            break;
        };
        let tag_end = lower[start..].find('>').map_or(close, |i| start + i);
        out.push_str(&html[at..start]);
        if !lower[start..tag_end].contains("data-vss-mention") {
            out.push_str(&html[start..close]);
        }
        at = close;
    }
    out.push_str(&html[at..]);
    out
}

/// A comment without its "Answer:" part. gh-plus wrote its answers the same way.
pub(super) fn request_part(html: &str) -> &str {
    static ANSWER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:<br\s*/?>\s*)?(?:<hr[^>]*>\s*)?<p>\s*<strong>Answer:</strong>")
            .expect("constant regex")
    });
    ANSWER.find(html).map_or(html, |m| &html[..m.start()])
}

/// The comment with `answer` under "Answer:". An earlier answer is replaced.
pub(super) fn with_answer(html: &str, answer: &str) -> String {
    let ask = request_part(html);
    format!("{ask}<br><hr><p><strong>Answer:</strong></p>{answer}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_ids_from_urls_and_text() {
        let url = "https://tfs.example.com/tfs/DefaultCollection/Doors/_workitems/edit/1234";
        assert_eq!(parse_work_item_id(url), Some(1234));
        assert_eq!(parse_work_item_id("1234"), Some(1234));
        assert_eq!(parse_work_item_id(" #1234 "), Some(1234));
        assert_eq!(parse_work_item_id("AB#1234"), Some(1234));
        assert_eq!(
            parse_work_item_id("https://dev.azure.com/acme/Doors/_workitems/edit/77/"),
            Some(77)
        );
        assert_eq!(parse_work_item_id("fix the door"), None);
    }

    #[test]
    fn finds_ab_refs() {
        assert_eq!(
            ab_refs("AB#1234: fix lock (AB#55, AB#1234) xAB#9"),
            vec![1234, 55]
        );
        assert!(ab_refs("no refs #12").is_empty());
    }

    #[test]
    fn reads_people_in_both_shapes() {
        let obj = json!({"displayName": "Sam Example", "uniqueName": "EXAMPLE\\sam", "id": "g1"});
        let p = person(&obj).unwrap();
        assert_eq!(
            (p.display.as_str(), p.id.as_deref()),
            ("Sam Example", Some("g1"))
        );
        let old = person(&json!("Sam Example <EXAMPLE\\sam>")).unwrap();
        assert_eq!(old.display, "Sam Example");
        assert_eq!(old.unique.as_deref(), Some("EXAMPLE\\sam"));
        assert_eq!(person(&json!("")), None);
    }

    #[test]
    fn detects_mentions_by_id_or_name() {
        let html = r##"<div><a href="#" data-vss-mention="version:2.0,ABC-123">@Sam Example</a> please look</div>"##;
        assert!(mentions(html, Some("abc-123"), &[]));
        assert!(mentions(html, None, &["Sam Example"]));
        assert!(!mentions(html, Some("other"), &["Alex"]));
    }

    #[test]
    fn converts_tables_lists_and_images() {
        let html = r##"<div><p>Steps:</p><ul><li>Open the <b>door</b></li><li>Close it</li></ul>
            <table><tr><th>Door</th><th>State</th></tr><tr><td>Front</td><td>Locked</td></tr></table>
            <img src="https://tfs.example.com/attachments/1.png" alt="plan">
            <a href="#" data-vss-mention="version:2.0,g1">@Sam Example</a></div>"##;
        let md = html_to_markdown(html);
        assert!(md.contains("Steps:"), "{md}");
        assert!(md.contains("*   Open the **door**"), "{md}");
        assert!(md.contains("| Door  | State  |"), "{md}");
        assert!(md.contains("| Front | Locked |"), "{md}");
        assert!(
            md.contains("![plan](https://tfs.example.com/attachments/1.png)"),
            "{md}"
        );
        assert!(
            md.contains("@Sam Example") && !md.contains("data-vss"),
            "{md}"
        );
    }

    #[test]
    fn github_hyperlinks_become_prs() {
        let pr = github_pr("https://github.com/acme/web/pull/7").unwrap();
        assert_eq!((pr.repo.as_str(), pr.number), ("acme/web", 7));
        assert_eq!(pr.provider.0, "github:github.com");
        assert_eq!(
            related_id("https://x.example.com/_apis/wit/workItems/42"),
            Some(42)
        );
    }

    #[test]
    fn details_keep_form_order_and_skip_missing_or_empty_fields() {
        let fields = json!({
            "System.Tags": "ui",
            "Microsoft.VSTS.Common.Priority": 1,
            "Microsoft.VSTS.Scheduling.StoryPoints": 5.0,
            "Microsoft.VSTS.Scheduling.OriginalEstimate": 2.5,
            "Microsoft.VSTS.Common.Severity": "",
            "Microsoft.VSTS.Common.Activity": null,
            "Contoso.FixedIn": "9.50.100",
            "System.Title": "not a detail"
        });
        let got: Vec<(String, String)> = details(fields.as_object().unwrap())
            .into_iter()
            .map(|f| (f.label, f.value))
            .collect();
        let want = [
            ("Priority", "1"),
            ("Story Points", "5"),
            ("Original Estimate", "2.5"),
            ("Tags", "ui"),
            ("Fixed In", "9.50.100"),
        ]
        .map(|(l, v)| (l.to_owned(), v.to_owned()));
        assert_eq!(got, want);
        assert!(details(&Map::new()).is_empty());
    }
}
