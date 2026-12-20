//! Pure helpers for the Kubernetes view: columns per kind, filters, sorting, favourites and
//! which pods belong to a service or deployment.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use pabrica_config::{Favourite, KubeView};
use pabrica_core::{KubeKind, KubeResource, Pod, Timestamp, selects};

use super::age;

/// How a column's values compare when sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColSort {
    Text,
    Number,
    /// `1/2`: by the share that is ready.
    Ratio,
    /// The object's age, from `created`.
    Age,
    /// An RFC 3339 time in a field, shown as an age.
    Since,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Col {
    pub key: &'static str,
    pub name: &'static str,
    pub width: f32,
    pub sort: ColSort,
}

const fn col(key: &'static str, name: &'static str, width: f32, sort: ColSort) -> Col {
    Col {
        key,
        name,
        width,
        sort,
    }
}

/// The star column: always first, never hidden.
pub const STAR: &str = "star";

/// Every column a kind can show, in order. Name and the star cannot be hidden.
pub fn columns(kind: KubeKind) -> Vec<Col> {
    use ColSort::*;
    let mut out = vec![
        col(STAR, "", 32.0, Text),
        col("namespace", "Namespace", 140.0, Text),
        col("name", "Name", 300.0, Text),
    ];
    out.extend(match kind {
        KubeKind::Pods => vec![
            col("ready", "Ready", 70.0, Ratio),
            col("status", "Status", 150.0, Text),
            col("restarts", "Restarts", 80.0, Number),
            col("age", "Age", 60.0, Age),
            col("node", "Node", 200.0, Text),
            col("context", "Context", 160.0, Text),
        ],
        KubeKind::Deployments => vec![
            col("ready", "Ready", 70.0, Ratio),
            col("up_to_date", "Up to date", 90.0, Number),
            col("available", "Available", 90.0, Number),
            col("age", "Age", 60.0, Age),
            col("images", "Images", 300.0, Text),
            col("context", "Context", 160.0, Text),
        ],
        KubeKind::Services => vec![
            col("type", "Type", 110.0, Text),
            col("cluster_ip", "Cluster IP", 120.0, Text),
            col("external_ip", "External IP", 220.0, Text),
            col("ports", "Ports", 160.0, Text),
            col("age", "Age", 60.0, Age),
            col("context", "Context", 160.0, Text),
        ],
        KubeKind::Ingresses => vec![
            col("class", "Class", 90.0, Text),
            col("hosts", "Hosts", 260.0, Text),
            col("address", "Address", 220.0, Text),
            col("ports", "Ports", 80.0, Text),
            col("age", "Age", 60.0, Age),
            col("context", "Context", 160.0, Text),
        ],
        KubeKind::CronJobs => vec![
            col("schedule", "Schedule", 120.0, Text),
            col("suspend", "Suspend", 80.0, Text),
            col("active", "Active", 70.0, Number),
            col("last_schedule", "Last schedule", 110.0, Since),
            col("age", "Age", 60.0, Age),
            col("context", "Context", 160.0, Text),
        ],
        KubeKind::Jobs => vec![
            col("completions", "Completions", 100.0, Ratio),
            col("status", "Status", 100.0, Text),
            col("duration", "Duration", 90.0, Text),
            col("age", "Age", 60.0, Age),
            col("context", "Context", 160.0, Text),
        ],
    });
    out
}

/// Columns hidden until the user shows them.
const HIDDEN_BY_DEFAULT: [&str; 1] = ["context"];

/// Whether a column can be hidden from the column menu.
pub fn hideable(key: &str) -> bool {
    !matches!(key, STAR | "name")
}

/// The columns shown for `kind`, with the widths the user dragged to.
pub fn visible_columns(kind: KubeKind, view: &KubeView) -> Vec<Col> {
    let prefs = view.columns.get(kind.key());
    columns(kind)
        .into_iter()
        .filter(|c| match prefs {
            Some(p) => !p.hidden.iter().any(|h| h == c.key) || !hideable(c.key),
            None => !HIDDEN_BY_DEFAULT.contains(&c.key),
        })
        .map(|mut c| {
            if let Some(w) = prefs.and_then(|p| p.widths.get(c.key)) {
                c.width = w.clamp(24.0, 2000.0);
            }
            c
        })
        .collect()
}

/// The saved columns of `kind`, made with the defaults when there are none yet.
pub fn prefs_mut(view: &mut KubeView, kind: KubeKind) -> &mut pabrica_config::ColumnPrefs {
    view.columns
        .entry(kind.key().to_owned())
        .or_insert_with(|| pabrica_config::ColumnPrefs {
            hidden: HIDDEN_BY_DEFAULT.iter().map(|s| (*s).to_owned()).collect(),
            widths: BTreeMap::new(),
        })
}

/// Shows or hides `key` for `kind`.
pub fn toggle_column(view: &mut KubeView, kind: KubeKind, key: &str) {
    let prefs = prefs_mut(view, kind);
    match prefs.hidden.iter().position(|h| h == key) {
        Some(i) => {
            prefs.hidden.remove(i);
        }
        None => prefs.hidden.push(key.to_owned()),
    }
}

/// A pod as a row like the other kinds, so one table shows them all.
pub fn pod_item(p: &Pod) -> KubeResource {
    let mut fields = BTreeMap::new();
    fields.insert("ready".to_owned(), p.ready.clone());
    fields.insert("status".to_owned(), p.status.clone());
    fields.insert("restarts".to_owned(), p.restarts.to_string());
    fields.insert("node".to_owned(), p.node.clone().unwrap_or_default());
    KubeResource {
        kind: KubeKind::Pods,
        context: p.context.clone(),
        namespace: p.namespace.clone(),
        name: p.name.clone(),
        created: p.created,
        fields,
        selector: BTreeMap::new(),
        unhealthy: pod_crashing(p),
    }
}

/// Statuses a crashing container shows.
const CRASH_STATUSES: [&str; 9] = [
    "CrashLoopBackOff",
    "Error",
    "OOMKilled",
    "ImagePullBackOff",
    "ErrImagePull",
    "CreateContainerConfigError",
    "CreateContainerError",
    "RunContainerError",
    "ContainerStatusUnknown",
];

/// The pod is crashing: a crash status, or running but not ready after restarts. Its row is red.
pub fn pod_crashing(p: &Pod) -> bool {
    let not_ready = p.ready.split_once('/').is_some_and(|(a, b)| a != b);
    CRASH_STATUSES.contains(&p.status.as_str())
        || p.status == "Failed"
        || (p.status == "Running" && not_ready && p.restarts > 0)
}

/// What made a pod, read off its name: `doors-api` for `doors-api-7d9c5b6f4-abcde`, `db` for
/// `db-0`, `migrate` for `migrate-29001-qq7rt`. Favourites match on this, so new pods still match.
pub fn base_name(pod: &str) -> String {
    let alnum = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    };
    let Some((head, last)) = pod.rsplit_once('-') else {
        return pod.to_owned();
    };
    if last.chars().all(|c| c.is_ascii_digit()) {
        return head.to_owned();
    }
    if last.len() != 5 || !alnum(last) {
        return pod.to_owned();
    }
    match head.rsplit_once('-') {
        Some((h, hash))
            if alnum(hash)
                && hash.chars().any(|c| c.is_ascii_digit())
                && (hash.chars().all(|c| c.is_ascii_digit()) || (6..=10).contains(&hash.len())) =>
        {
            h.to_owned()
        }
        _ => head.to_owned(),
    }
}

/// The name a star is saved under: a pod's base name, else the object's own.
pub fn fav_name(r: &KubeResource) -> String {
    match r.kind {
        KubeKind::Pods => base_name(&r.name),
        _ => r.name.clone(),
    }
}

/// The star a row matches: its base name, a wildcard, or a pod star saved with a full pod name
/// before stars took the base name.
pub fn star_of<'a>(view: &'a KubeView, r: &KubeResource) -> Option<&'a Favourite> {
    let name = fav_name(r);
    view.favourites.iter().find(|f| {
        f.in_namespace(&r.namespace)
            && (f.matches(&name)
                || (r.kind == KubeKind::Pods
                    && !f.name.contains('*')
                    && base_name(&f.name) == name))
    })
}

pub fn is_favourite(view: &KubeView, r: &KubeResource) -> bool {
    star_of(view, r).is_some()
}

/// The star a click toggles: the one the row matches, so an old or wildcard star comes off, else a new
/// one on the row's base name.
pub fn toggle_key(view: &KubeView, r: &KubeResource) -> (String, String) {
    match star_of(view, r) {
        Some(f) => (f.namespace.clone(), f.name.clone()),
        None => (r.namespace.clone(), fav_name(r)),
    }
}

/// What a star covers, for its tooltip: `doors-api-*` for a pod star, else the name.
pub fn star_pattern(f: &Favourite, kind: KubeKind) -> String {
    if kind == KubeKind::Pods && !f.name.contains('*') {
        format!("{}-*", base_name(&f.name))
    } else {
        f.name.clone()
    }
}

/// Only favourites show: some exist and Show all is off.
pub fn favourites_only(view: &KubeView) -> bool {
    !view.favourites.is_empty() && !view.show_all
}

/// A cell's text.
pub fn cell_text(r: &KubeResource, key: &str, now: Timestamp) -> String {
    match key {
        "namespace" => r.namespace.clone(),
        "name" => r.name.clone(),
        "context" => r.context.clone(),
        "age" => age(r.created, now),
        "last_schedule" => {
            let at = r
                .fields
                .get(key)
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.with_timezone(&chrono::Utc));
            if at.is_some() {
                age(at, now)
            } else {
                "-".into()
            }
        }
        _ => r.fields.get(key).cloned().unwrap_or_default(),
    }
}

/// The filter box: plain words match anywhere, `column:value` matches one column.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub words: Vec<String>,
    pub cols: Vec<(String, String)>,
}

/// Reads `doors status:crash ns:alarms`. A column is named by its key or name, or a start of
/// either (`stat`, `ns` for namespace); an unknown one is a plain word.
pub fn parse_filter(text: &str, cols: &[Col]) -> Filter {
    let mut f = Filter::default();
    for w in text.split_whitespace() {
        let w = w.to_lowercase();
        let hit = w.split_once(':').and_then(|(k, v)| {
            let k = if k == "ns" { "namespace" } else { k };
            let col = cols.iter().find(|c| {
                c.key != STAR
                    && (c.key.starts_with(k)
                        || c.name.to_lowercase().replace(' ', "_").starts_with(k))
            })?;
            Some((col.key.to_owned(), v.to_owned()))
        });
        match hit {
            Some(kv) if !kv.0.is_empty() && !kv.1.is_empty() => f.cols.push(kv),
            _ => f.words.push(w),
        }
    }
    f
}

/// Every word appears in some column, and every `column:value` in that column.
pub fn matches(r: &KubeResource, f: &Filter, cols: &[Col], now: Timestamp) -> bool {
    let words_ok = f.words.is_empty() || {
        let hay = cols
            .iter()
            .map(|c| cell_text(r, c.key, now))
            .chain([r.context.clone()])
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        f.words.iter().all(|w| hay.contains(w.as_str()))
    };
    words_ok
        && f.cols
            .iter()
            .all(|(k, v)| cell_text(r, k, now).to_lowercase().contains(v.as_str()))
}

fn ratio(s: &str) -> f64 {
    match s.split_once('/') {
        Some((a, b)) => {
            let (a, b) = (
                a.parse::<f64>().unwrap_or(0.0),
                b.parse::<f64>().unwrap_or(0.0),
            );
            if b > 0.0 { a / b } else { 0.0 }
        }
        None => s.parse().unwrap_or(0.0),
    }
}

/// Orders two rows by column `c`, ascending.
pub fn compare(a: &KubeResource, b: &KubeResource, c: &Col, now: Timestamp) -> Ordering {
    let (x, y) = (cell_text(a, c.key, now), cell_text(b, c.key, now));
    match c.sort {
        ColSort::Text => x.to_lowercase().cmp(&y.to_lowercase()),
        ColSort::Number => x
            .parse::<f64>()
            .unwrap_or(0.0)
            .total_cmp(&y.parse::<f64>().unwrap_or(0.0)),
        ColSort::Ratio => ratio(&x).total_cmp(&ratio(&y)),
        // Youngest first reads as "ascending age".
        ColSort::Age => b.created.cmp(&a.created),
        ColSort::Since => b.fields.get(c.key).cmp(&a.fields.get(c.key)),
    }
}

/// The pods (indices into `pods`) a service, deployment or job selects, in its cluster and namespace.
pub fn pods_of(r: &KubeResource, pods: &[Pod]) -> Vec<usize> {
    pods.iter()
        .enumerate()
        .filter(|(_, p)| {
            p.context == r.context && p.namespace == r.namespace && selects(&r.selector, &p.labels)
        })
        .map(|(i, _)| i)
        .collect()
}

/// A row of the table: an object, or one of its pods under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Item(usize),
    Child { parent: usize, pod: usize },
}

/// The key a row is expanded or opened by.
pub type RowKey = (String, String, String);

pub fn row_key(r: &KubeResource) -> RowKey {
    (r.context.clone(), r.namespace.clone(), r.name.clone())
}

/// The rows to draw: matching (and, unless Show all, favourite) items in sort order, each
/// expanded one followed by its pods.
#[allow(clippy::too_many_arguments)]
pub fn build_lines(
    items: &[KubeResource],
    pods: &[Pod],
    cols: &[Col],
    filter: &Filter,
    view: &KubeView,
    sort: Option<(&str, bool)>,
    expanded: &HashSet<RowKey>,
    now: Timestamp,
) -> Vec<Line> {
    let favs = favourites_only(view);
    let mut shown: Vec<usize> = (0..items.len())
        .filter(|&i| {
            let r = &items[i];
            (!favs || is_favourite(view, r)) && matches(r, filter, cols, now)
        })
        .collect();
    if let Some((STAR, desc)) = sort {
        // Starred first ascending; stable, so ties keep their order.
        shown.sort_by_key(|&i| is_favourite(view, &items[i]) == desc);
    } else if let Some((key, desc)) = sort
        && let Some(c) = columns(items.first().map_or(KubeKind::Pods, |r| r.kind))
            .into_iter()
            .find(|c| c.key == key)
    {
        shown.sort_by(|&a, &b| {
            let o = compare(&items[a], &items[b], &c, now);
            if desc { o.reverse() } else { o }
        });
    }
    let mut out = Vec::new();
    for i in shown {
        out.push(Line::Item(i));
        if expanded.contains(&row_key(&items[i])) {
            out.extend(
                pods_of(&items[i], pods)
                    .into_iter()
                    .map(|pod| Line::Child { parent: i, pod }),
            );
        }
    }
    out
}

/// A pod row under its service or deployment: pod values where the parent's column has one,
/// and its status in the first column that has none.
pub fn child_cell(p: &Pod, cols: &[Col], key: &str, now: Timestamp) -> String {
    let item = pod_item(p);
    let pod_has = |k: &str| {
        matches!(k, "namespace" | "name" | "age" | "context" | STAR) || item.fields.contains_key(k)
    };
    if pod_has(key) {
        return match key {
            "name" => format!("  {}", p.name),
            STAR => String::new(),
            _ => cell_text(&item, key, now),
        };
    }
    let first_free = cols.iter().find(|c| !pod_has(c.key)).map(|c| c.key);
    if first_free == Some(key) {
        format!("{} {}, {} restarts", p.status, p.ready, p.restarts)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;

    fn now() -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
    }

    fn pod(name: &str, status: &str, ready: &str, restarts: u32, app: &str) -> Pod {
        Pod {
            context: "dev".into(),
            namespace: "doors".into(),
            name: name.into(),
            ready: ready.into(),
            status: status.into(),
            restarts,
            created: Some(now() - chrono::Duration::hours(restarts.into())),
            node: Some("node-a".into()),
            labels: [("app".to_owned(), app.to_owned())].into(),
        }
    }

    fn service(name: &str, app: &str) -> KubeResource {
        KubeResource {
            kind: KubeKind::Services,
            context: "dev".into(),
            namespace: "doors".into(),
            name: name.into(),
            created: None,
            fields: [("type".to_owned(), "ClusterIP".to_owned())].into(),
            selector: [("app".to_owned(), app.to_owned())].into(),
            unhealthy: false,
        }
    }

    #[test]
    fn a_service_with_two_replicas_expands_to_its_two_pods() {
        let pods = vec![
            pod(
                "doors-api-7d9c5b6f4-abcde",
                "Running",
                "1/1",
                0,
                "doors-api",
            ),
            pod("alarms-5f8d7c9b8-xyz12", "Running", "1/1", 0, "alarms"),
            pod(
                "doors-api-7d9c5b6f4-fghij",
                "Running",
                "1/1",
                0,
                "doors-api",
            ),
        ];
        let items = vec![
            service("doors-api", "doors-api"),
            service("alarms", "alarms"),
        ];
        let cols = columns(KubeKind::Services);
        let mut open = HashSet::new();
        open.insert(row_key(&items[0]));
        let lines = build_lines(
            &items,
            &pods,
            &cols,
            &Filter::default(),
            &KubeView::default(),
            Some(("name", false)),
            &open,
            now(),
        );
        assert_eq!(
            lines,
            [
                Line::Item(1),
                Line::Item(0),
                Line::Child { parent: 0, pod: 0 },
                Line::Child { parent: 0, pod: 2 },
            ]
        );
        // The pod's status lands in the first column a pod has no value for.
        assert_eq!(
            child_cell(&pods[0], &cols, "type", now()),
            "Running 1/1, 0 restarts"
        );
        assert_eq!(child_cell(&pods[0], &cols, "cluster_ip", now()), "");
        assert_eq!(
            child_cell(&pods[0], &cols, "name", now()),
            "  doors-api-7d9c5b6f4-abcde"
        );
        // Another namespace's pods are not its pods.
        let mut other = pods[0].clone();
        other.namespace = "alarms".into();
        assert!(pods_of(&items[0], &[other]).is_empty());
    }

    #[test]
    fn old_full_name_stars_and_wildcards_match_replaced_pods() {
        let star = |name: &str| KubeView {
            favourites: vec![Favourite {
                namespace: "doors".into(),
                name: name.into(),
            }],
            ..Default::default()
        };
        let new_pod = pod_item(&pod("doors-api-22222bbb-ccccc", "Running", "1/1", 0, "x"));
        let old = star("doors-api-11111aaa-bbbbb");
        assert!(
            is_favourite(&old, &new_pod),
            "a star saved with the old pod's full name"
        );
        assert_eq!(
            toggle_key(&old, &new_pod).1,
            "doors-api-11111aaa-bbbbb",
            "unstarring removes that old star"
        );
        assert_eq!(
            star_pattern(&old.favourites[0], KubeKind::Pods),
            "doors-api-*"
        );
        assert!(is_favourite(&star("doors-*"), &new_pod), "a wildcard");
        assert!(!is_favourite(&star("alarms-*"), &new_pod));
        assert_eq!(toggle_key(&KubeView::default(), &new_pod).1, "doors-api");
    }

    #[test]
    fn favourites_match_new_pods_of_the_same_deployment() {
        assert_eq!(base_name("doors-api-7d9c5b6f4-abcde"), "doors-api");
        assert_eq!(base_name("alarms-worker-5f8d7c9b8-xyz12"), "alarms-worker");
        assert_eq!(base_name("db-0"), "db");
        assert_eq!(base_name("db-migrate-29001-qq7rt"), "db-migrate");
        assert_eq!(base_name("fluentd-x7k2p"), "fluentd");
        assert_eq!(base_name("doors-api"), "doors-api");
        let mut view = KubeView {
            favourites: vec![Favourite {
                namespace: "doors".into(),
                name: "doors-api".into(),
            }],
            ..Default::default()
        };
        let items: Vec<KubeResource> = [
            pod("doors-api-11111aaa-bbbbb", "Running", "1/1", 0, "doors-api"),
            pod("alarms-5f8d7c9b8-xyz12", "Running", "1/1", 0, "alarms"),
        ]
        .iter()
        .map(pod_item)
        .collect();
        let cols = columns(KubeKind::Pods);
        let run = |view: &KubeView| {
            build_lines(
                &items,
                &[],
                &cols,
                &Filter::default(),
                view,
                None,
                &HashSet::new(),
                now(),
            )
        };
        assert_eq!(run(&view), [Line::Item(0)], "favourites only");
        view.show_all = true;
        assert_eq!(run(&view).len(), 2);
        view.favourites[0].name = "alarms".into();
        let star_sort = |desc: bool| {
            build_lines(
                &items,
                &[],
                &cols,
                &Filter::default(),
                &view,
                Some((STAR, desc)),
                &HashSet::new(),
                now(),
            )
        };
        assert_eq!(
            star_sort(false),
            [Line::Item(1), Line::Item(0)],
            "starred first"
        );
        assert_eq!(
            star_sort(true),
            [Line::Item(0), Line::Item(1)],
            "starred last"
        );
        view.show_all = false;
        view.favourites.clear();
        assert_eq!(run(&view).len(), 2, "no favourites shows everything");
    }

    #[test]
    fn crashing_pods_are_told_apart_from_starting_ones() {
        assert!(pod_crashing(&pod("a", "CrashLoopBackOff", "0/1", 5, "a")));
        assert!(pod_crashing(&pod("a", "OOMKilled", "0/1", 1, "a")));
        assert!(pod_crashing(&pod("a", "ImagePullBackOff", "0/1", 0, "a")));
        assert!(pod_crashing(&pod("a", "Error", "0/1", 0, "a")));
        assert!(
            pod_crashing(&pod("a", "Running", "0/1", 3, "a")),
            "not ready and restarting"
        );
        assert!(
            !pod_crashing(&pod("a", "Running", "0/1", 0, "a")),
            "still starting"
        );
        assert!(!pod_crashing(&pod("a", "Pending", "0/1", 0, "a")));
        assert!(!pod_crashing(&pod("a", "Running", "1/1", 7, "a")));
        assert!(pod_item(&pod("a", "CrashLoopBackOff", "0/1", 5, "a")).unhealthy);
    }

    #[test]
    fn column_filters_and_sorting() {
        let items: Vec<KubeResource> = [
            pod("doors-api-1", "Running", "1/1", 2, "doors-api"),
            pod("alarms-1", "CrashLoopBackOff", "0/1", 9, "alarms"),
            pod("web-1", "Running", "1/2", 0, "web"),
        ]
        .iter()
        .map(pod_item)
        .collect();
        let cols = columns(KubeKind::Pods);
        let f = parse_filter("stat:crash", &cols);
        assert_eq!(f.cols, [("status".to_owned(), "crash".to_owned())]);
        assert!(f.words.is_empty());
        let shown: Vec<_> = items
            .iter()
            .filter(|r| matches(r, &f, &cols, now()))
            .collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].name, "alarms-1");
        let f = parse_filter("ns:doors api", &cols);
        assert_eq!(f.cols[0].0, "namespace");
        assert_eq!(f.words, ["api"]);
        assert_eq!(parse_filter("nope:x", &cols).words, ["nope:x"]);

        let sorted = |key: &str, desc: bool| -> Vec<String> {
            build_lines(
                &items,
                &[],
                &cols,
                &Filter::default(),
                &KubeView::default(),
                Some((key, desc)),
                &HashSet::new(),
                now(),
            )
            .into_iter()
            .map(|l| match l {
                Line::Item(i) => items[i].name.clone(),
                Line::Child { .. } => String::new(),
            })
            .collect()
        };
        assert_eq!(
            sorted("restarts", true),
            ["alarms-1", "doors-api-1", "web-1"]
        );
        assert_eq!(sorted("ready", false), ["alarms-1", "web-1", "doors-api-1"]);
        // Age ascending: youngest first (restarts doubled as hours old here).
        assert_eq!(sorted("age", false), ["web-1", "doors-api-1", "alarms-1"]);
    }

    #[test]
    fn hidden_columns_and_widths_come_from_config() {
        let mut view = KubeView::default();
        let keys = |v: &KubeView| -> Vec<&'static str> {
            visible_columns(KubeKind::Pods, v)
                .iter()
                .map(|c| c.key)
                .collect()
        };
        assert!(!keys(&view).contains(&"context"), "hidden by default");
        toggle_column(&mut view, KubeKind::Pods, "node");
        assert!(!keys(&view).contains(&"node"));
        toggle_column(&mut view, KubeKind::Pods, "context");
        assert!(keys(&view).contains(&"context"));
        toggle_column(&mut view, KubeKind::Pods, "node");
        assert!(keys(&view).contains(&"node"));
        view.columns
            .get_mut("pods")
            .unwrap()
            .widths
            .insert("name".into(), 420.0);
        let name = visible_columns(KubeKind::Pods, &view)
            .into_iter()
            .find(|c| c.key == "name")
            .unwrap();
        assert_eq!(name.width, 420.0);
        assert!(!hideable("name") && !hideable(STAR) && hideable("status"));
    }
}
