//! Runbooks: one Markdown file each in `<config>/runbooks/`. Code blocks with a known name are
//! cells that read live data. The plan is in `docs/plans/runbooks.md`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pabrica_core::{Incident, IncidentUrgency};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{MetricsPanel, Panel, duration_secs};

/// Which alerts a runbook is for. All that is named must fit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertMatch {
    /// The full name of the PagerDuty service, or its id.
    pub service: Option<String>,
    /// Any part of the alert title.
    pub title: Option<String>,
    pub urgency: Option<IncidentUrgency>,
}

/// Whether `alert` is of the PagerDuty service with this full name or id, in any case.
pub fn is_service(service: &str, alert: &Incident) -> bool {
    let same = |a: &str| a.trim().to_lowercase() == service.trim().to_lowercase();
    same(&alert.service.name) || same(&alert.service.id)
}

impl AlertMatch {
    /// How many of its fields fit `alert`, or none when one does not.
    fn fits(&self, alert: &Incident) -> Option<usize> {
        let service = self.service.as_ref().map(|s| is_service(s, alert));
        let part = |t: &String| {
            alert
                .title
                .to_lowercase()
                .contains(&t.trim().to_lowercase())
        };
        let title = self.title.as_ref().map(part);
        let urgency = self.urgency.map(|u| u == alert.urgency);
        let named: Vec<bool> = [service, title, urgency].into_iter().flatten().collect();
        (!named.is_empty() && named.iter().all(|fits| *fits)).then_some(named.len())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Text(String),
    Chart(MetricsPanel),
    Panel(Panel),
    Diagram(Diagram),
    Canary(Canary),
    /// A box to ask Claude in, with the question it starts with.
    Ask(String),
}

/// The last runs of a CloudWatch Synthetics canary.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Canary {
    pub name: String,
    /// Passed runs in a row that count as recovered. Unset follows `pagerduty.canary_green_runs`.
    #[serde(default)]
    pub green_runs: Option<u32>,
}

/// Parts and links in Mermaid, each part coloured by the check behind it.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagram {
    pub flow: String,
    /// By the id of the part in `flow`.
    pub checks: BTreeMap<String, Check>,
}

/// What says if one part of a [`Diagram`] is well.
#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    /// Pods with this name, or whose name starts with it and a dash.
    Pods {
        name: String,
        namespace: Option<String>,
    },
    /// The latest value of each series of a PromQL query.
    Prometheus {
        query: String,
        red_below: Option<f64>,
        red_above: Option<f64>,
    },
    /// Open PagerDuty incidents of the service with this name or id.
    Alarm(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Runbook {
    pub title: String,
    pub matches: Vec<AlertMatch>,
    /// Unset follows the one picked on the page.
    pub environment: Option<String>,
    pub range: String,
    /// Its cells run when it opens. Otherwise each waits for its Run button.
    pub run_on_open: bool,
    pub cells: Vec<Cell>,
}

#[derive(Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RunWhen {
    Open,
    #[default]
    Click,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    title: String,
    #[serde(rename = "match", default)]
    matches: Vec<AlertMatch>,
    #[serde(default)]
    environment: Option<String>,
    #[serde(default)]
    range: Option<String>,
    #[serde(default)]
    run: RunWhen,
}

#[derive(Deserialize)]
struct Chart {
    #[serde(default)]
    title: String,
    #[serde(flatten)]
    rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDiagram {
    flow: String,
    #[serde(default)]
    checks: BTreeMap<String, RawCheck>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawCheck {
    pods: Option<String>,
    namespace: Option<String>,
    prometheus: Option<String>,
    red_below: Option<f64>,
    red_above: Option<f64>,
    alarm: Option<String>,
}

/// Reads and checks one runbook. Errors start with `file_name` and name the line.
pub fn parse_runbook(text: &str, file_name: &str) -> Result<Runbook, String> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let bad = |m: String| format!("{file_name}: {m}");
    let head = text.strip_prefix("---\n");
    let Some((head, body)) = head.and_then(|t| t.split_once("\n---\n")) else {
        return Err(bad("it must start with a --- block that has a title".into()));
    };
    let first = head.lines().count() + 3;
    let head: Head = serde_saphyr::from_str(head).map_err(|e| bad(e.to_string()))?;
    if head.title.trim().is_empty() {
        return Err(bad("title must not be empty".into()));
    }
    let range = head.range.unwrap_or_else(|| "1h".into());
    let Some(secs) = duration_secs(&range) else {
        let m = format!("range \"{range}\" is not a duration such as 15m, 6h or 7d");
        return Err(bad(m));
    };
    let minutes = secs.div_ceil(60);
    let mut cells = cells(body, first, minutes).map_err(bad)?;
    // Every runbook ends with a place to ask.
    if !cells.iter().any(|c| matches!(c, Cell::Ask(_))) {
        cells.push(Cell::Ask(String::new()));
    }
    Ok(Runbook {
        run_on_open: head.run == RunWhen::Open,
        title: head.title,
        matches: head.matches,
        environment: head.environment,
        range,
        cells,
    })
}

fn cells(body: &str, first: usize, minutes: u64) -> Result<Vec<Cell>, String> {
    let (mut out, mut text) = (Vec::new(), String::new());
    let mut lines = body.lines().enumerate();
    while let Some((at, line)) = lines.next() {
        let mark: String = line.chars().take_while(|c| *c == '`').collect();
        let name = line[mark.len()..].trim();
        if mark.len() < 3 || name.contains('`') {
            text.push_str(line);
            text.push('\n');
            continue;
        }
        let ends =
            |l: &str| l.trim_end().len() >= mark.len() && l.trim_end().trim_matches('`').is_empty();
        let (mut inner, mut closed) = (String::new(), false);
        for (_, l) in lines.by_ref() {
            if ends(l) {
                closed = true;
                break;
            }
            inner.push_str(l);
            inner.push('\n');
        }
        let say = |e: String| format!("line {}, {name}: {e}", first + at);
        let cell = match name {
            "prometheus" => chart(&inner).map(Cell::Chart),
            "diagram" => diagram(&inner).map(Cell::Diagram),
            "canary" => canary(&inner).map(Cell::Canary),
            "ask" => Ok(Cell::Ask(inner.trim().to_owned())),
            "logs" | "pods" => panel(name, &inner, minutes).map(Cell::Panel),
            _ => {
                text.push_str(&format!("{line}\n{inner}{mark}\n"));
                continue;
            }
        };
        if !closed {
            return Err(say("the block has no end".into()));
        }
        push_text(&mut out, &mut text);
        out.push(cell.map_err(say)?);
    }
    push_text(&mut out, &mut text);
    Ok(out)
}

fn push_text(out: &mut Vec<Cell>, text: &mut String) {
    let t = std::mem::take(text);
    if !t.trim().is_empty() {
        out.push(Cell::Text(t.trim_matches('\n').to_owned()));
    }
}

fn yaml<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    serde_saphyr::from_str(text).map_err(|e| e.to_string())
}

/// A dashboard panel, as wide as the page and with a title that may be left out.
fn chart(text: &str) -> Result<MetricsPanel, String> {
    let Chart { title, mut rest } = yaml(text)?;
    rest.insert("title".into(), title.into());
    rest.entry("width").or_insert(12.into());
    let p: MetricsPanel = serde_json::from_value(rest.into()).map_err(|e| e.to_string())?;
    match p.query.trim().is_empty() || !(1..=12).contains(&p.width) {
        true => Err("it needs a query, and a width of 1 to 12".into()),
        false => Ok(p),
    }
}

fn canary(text: &str) -> Result<Canary, String> {
    let c: Canary = yaml(text)?;
    match c.name.trim().is_empty() || c.green_runs == Some(0) {
        true => Err("it needs a name, and green_runs of 1 or more".into()),
        false => Ok(c),
    }
}

fn diagram(text: &str) -> Result<Diagram, String> {
    let RawDiagram { mut flow, checks } = yaml(text)?;
    let words = |t: &str| -> Vec<String> {
        let split = t.split(|c: char| !(c.is_alphanumeric() || c == '_'));
        split.map(str::to_owned).collect()
    };
    let known = words(&flow);
    let first = known.iter().find(|w| !w.is_empty());
    let Some(first) = first else {
        return Err("flow must not be empty".into());
    };
    if !matches!(first.as_str(), "flowchart" | "graph") {
        flow.insert_str(0, "flowchart LR\n");
    }
    let one = |(id, raw): (String, RawCheck)| match known.contains(&id) {
        false => Err(format!(
            "{id} has a check, but it is not a part of the flow"
        )),
        true => check(raw)
            .map(|c| (id.clone(), c))
            .map_err(|e| format!("{id}: {e}")),
    };
    let checks = checks.into_iter().map(one).collect::<Result<_, _>>()?;
    Ok(Diagram { flow, checks })
}

fn check(raw: RawCheck) -> Result<Check, String> {
    let limits = raw.red_below.is_some() || raw.red_above.is_some();
    match raw {
        RawCheck {
            pods: Some(name),
            prometheus: None,
            alarm: None,
            namespace,
            ..
        } if !limits && !name.trim().is_empty() => Ok(Check::Pods { name, namespace }),
        RawCheck {
            prometheus: Some(query),
            pods: None,
            namespace: None,
            alarm: None,
            red_below,
            red_above,
        } if limits && !query.trim().is_empty() => Ok(Check::Prometheus {
            query,
            red_below,
            red_above,
        }),
        RawCheck {
            alarm: Some(service),
            pods: None,
            namespace: None,
            prometheus: None,
            ..
        } if !limits && !service.trim().is_empty() => Ok(Check::Alarm(service)),
        _ => Err("a check is one of: pods, with a namespace if you like. prometheus, with red_below or red_above. alarm".into()),
    }
}

fn panel(kind: &str, text: &str, minutes: u64) -> Result<Panel, String> {
    let mut all: serde_json::Map<String, serde_json::Value> = match text.trim().is_empty() {
        true => Default::default(),
        false => yaml(text)?,
    };
    let known: &[&str] = match kind {
        "logs" => &["title", "groups", "filter", "minutes", "mode", "limit"],
        _ => &["title", "namespace", "selector"],
    };
    // Said, as a word that is skipped would show more than the runbook asks for.
    if let Some(k) = all.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(format!(
            "{k} is not known here. It takes {}",
            known.join(", ")
        ));
    }
    if kind == "logs" {
        all.entry("minutes").or_insert(minutes.into());
    }
    all.insert("type".into(), kind.into());
    serde_json::from_value(all.into()).map_err(|e| e.to_string())
}

/// Every runbook (`*.md`) in `dir`, by file name, each parsed or with its error.
pub fn load_runbooks(dir: &Path) -> Vec<(PathBuf, Result<Runbook, String>)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten();
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")))
        .collect();
    files.sort();
    let read = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let text = std::fs::read_to_string(p).map_err(|e| format!("{name}: {e}"))?;
        parse_runbook(&text, &name)
    };
    files.into_iter().map(|p| (p.clone(), read(&p))).collect()
}

/// The runbooks for `alert`, the best first: most named fields, then file order.
pub fn runbooks_for<'a, K>(all: &'a [(K, Runbook)], alert: &Incident) -> Vec<&'a K> {
    let best = |r: &Runbook| r.matches.iter().filter_map(|m| m.fits(alert)).max();
    let mut hits: Vec<_> = (all.iter())
        .filter_map(|(k, r)| Some((best(r)?, k)))
        .collect();
    hits.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    hits.into_iter().map(|(_, k)| k).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PanelKind;

    const FILE: &str = "---\ntitle: Checkout is slow\nmatch:\n  - service: checkout-api\n    title: Latency\n  - urgency: high\nenvironment: production\n---\nLook at `errors` first.\n\n```prometheus\ntitle: Errors\nquery: up\ntype: stat\n```\n\n```sh\nkubectl get pods\n```\nThen the pods.\n```pods\n```\n```logs\nfilter: timeout\n```\n";

    fn alert(service: &str, title: &str, urgency: &str) -> Incident {
        serde_json::from_value(serde_json::json!({
            "id": "Q1", "title": title, "status": "triggered", "urgency": urgency,
            "service": { "id": "PSVC1", "name": service },
            "url": "https://acme.pagerduty.com/incidents/Q1",
            "created_at": "2026-12-24T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn a_file_becomes_text_and_cells_in_order() {
        for text in [FILE.to_owned(), FILE.replace('\n', "\r\n")] {
            let r = parse_runbook(&text, "a.md").unwrap();
            assert_eq!(
                (r.title.as_str(), r.range.as_str()),
                ("Checkout is slow", "1h")
            );
            assert_eq!(r.environment.as_deref(), Some("production"));
            let [
                Cell::Text(a),
                Cell::Chart(c),
                Cell::Text(b),
                Cell::Panel(p),
                Cell::Panel(l),
                Cell::Ask(ask),
            ] = &r.cells[..]
            else {
                panic!("{:?}", r.cells)
            };
            assert!(
                ask.is_empty() && !r.run_on_open,
                "a place to ask, and nothing runs"
            );
            assert_eq!(a, "Look at `errors` first.");
            assert_eq!((c.kind, c.width), (PanelKind::Stat, 12));
            assert_eq!(b, "```sh\nkubectl get pods\n```\nThen the pods.");
            assert!(matches!(p, Panel::Pods { .. }));
            let Panel::Logs { query, .. } = l else {
                panic!("{l:?}")
            };
            // The range of the runbook, as the cell has no minutes of its own.
            assert_eq!((query.filter.as_str(), query.minutes), ("timeout", 60));
        }
    }

    #[test]
    fn a_diagram_has_a_flow_and_a_check_for_each_part_that_has_one() {
        let cell = |flow: &str| {
            let text = format!(
                "---\ntitle: a\n---\n```diagram\nflow: |\n{flow}checks:\n  api: {{ pods: checkout-api }}\n  db: {{ prometheus: \"pg_up\", red_below: 1 }}\n  mq: {{ alarm: queues }}\n```\n"
            );
            match parse_runbook(&text, "a.md").unwrap().cells.remove(0) {
                Cell::Diagram(d) => d,
                other => panic!("{other:?}"),
            }
        };
        let d = cell("  api[Checkout API] --> db[(Database)]\n  api --> mq\n");
        assert!(
            d.flow.starts_with("flowchart LR\napi[Checkout API]"),
            "{}",
            d.flow
        );
        let want = [
            Check::Pods {
                name: "checkout-api".into(),
                namespace: None,
            },
            Check::Prometheus {
                query: "pg_up".into(),
                red_below: Some(1.),
                red_above: None,
            },
            Check::Alarm("queues".into()),
        ];
        assert!(d.checks.values().eq(&want), "{:?}", d.checks);
        let own = cell("  graph TD\n  api --> db\n  db --> mq\n");
        assert!(own.flow.starts_with("graph TD\n"), "{}", own.flow);
    }

    #[test]
    fn a_canary_an_ask_cell_and_run_on_open_are_read() {
        let text = "---\ntitle: a\nrun: open\n---\n```canary\nname: checkout\ngreen_runs: 3\n```\n```ask\nWhat changed\nin the last hour?\n```\nDone.\n";
        let r = parse_runbook(text, "a.md").unwrap();
        assert!(r.run_on_open);
        let canary = Canary {
            name: "checkout".into(),
            green_runs: Some(3),
        };
        let want = [
            Cell::Canary(canary),
            Cell::Ask("What changed\nin the last hour?".into()),
            Cell::Text("Done.".into()),
        ];
        assert_eq!(r.cells, want, "it has a place to ask, so no other is added");
    }

    #[test]
    fn a_mistake_names_the_file_and_the_line() {
        for (text, want) in [
            ("no head", "must start with a --- block"),
            ("---\ntitle: a\nmatch:\n  - servise: x\n---\n", "servise"),
            ("---\ntitle: a\nrange: soon\n---\n", "is not a duration"),
            (
                "---\ntitle: a\n---\nhi\n```prometheus\ntitle: b\n```\n",
                "line 5, prometheus",
            ),
            (
                "---\ntitle: a\n---\n```logs\nquery: x\n```\n",
                "line 4, logs: query is not known here",
            ),
            (
                "---\ntitle: a\n---\n```pods\n",
                "line 4, pods: the block has no end",
            ),
            (
                "---\ntitle: a\n---\n```diagram\nflow: a --> b\nchecks:\n  c: { pods: x }\n```\n",
                "line 4, diagram: c has a check, but it is not a part of the flow",
            ),
            (
                "---\ntitle: a\n---\n```canary\ngreen_runs: 2\n```\n",
                "line 4, canary",
            ),
            ("---\ntitle: a\nrun: soon\n---\n", "soon"),
            // With no limit it could never be red.
            (
                "---\ntitle: a\n---\n```diagram\nflow: a --> b\nchecks:\n  a: { prometheus: up }\n```\n",
                "a: a check is one of",
            ),
            (
                "---\ntitle: a\n---\n```diagram\nflow: a --> b\nchecks:\n  a: { pod: x }\n```\n",
                "pod",
            ),
        ] {
            let e = parse_runbook(text, "a.md").unwrap_err();
            assert!(e.starts_with("a.md: ") && e.contains(want), "{e}");
        }
    }

    #[test]
    fn the_runbook_that_names_most_of_an_alert_comes_first() {
        let book = |matches: &str| {
            let text = format!("---\ntitle: a\nmatch: {matches}\n---\n");
            parse_runbook(&text, "a.md").unwrap()
        };
        let all = [
            ("none", book("[]")),
            ("empty", book("[{}]")),
            ("urgent", book("[{urgency: high}]")),
            ("both", book("[{service: Checkout-API, title: LATENCY}]")),
            ("id", book("[{service: psvc1}]")),
        ];
        let found = |a: &Incident| {
            runbooks_for(&all, a)
                .into_iter()
                .copied()
                .collect::<Vec<_>>()
        };
        let high = alert("checkout-api", "High latency", "high");
        assert_eq!(found(&high), ["both", "urgent", "id"]);
        assert_eq!(found(&alert("checkout-api", "Down", "low")), ["id"]);
        assert!(found(&alert("x", "y", "low")).contains(&"id"));
    }

    #[test]
    fn a_broken_file_does_not_hide_the_others() {
        let d = tempfile::tempdir().unwrap();
        assert!(load_runbooks(&d.path().join("missing")).is_empty());
        for (name, text) in [("b.md", FILE), ("a.md", "x"), ("notes.txt", "x")] {
            std::fs::write(d.path().join(name), text).unwrap();
        }
        let all = load_runbooks(d.path());
        assert_eq!(all.len(), 2);
        assert!(all[0].1.is_err() && all[1].1.is_ok());
    }
}
