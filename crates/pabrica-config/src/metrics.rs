//! Prometheus dashboards, one YAML file each under `<config>/dashboards/`, so they can be edited
//! by hand, reviewed in git and backed up with chezmoi. Each DevOps environment's
//! `prometheus_url` is the data source; `prometheus:<env>` holds an optional bearer token.

use std::path::{Path, PathBuf};

use pabrica_core::SecretKey;

use crate::{Dashboard, Panel};
use serde::{Deserialize, Serialize};

/// The keystore entry holding `env`'s Prometheus token.
pub fn prometheus_secret(env: &str) -> SecretKey {
    SecretKey(format!("prometheus:{env}"))
}

/// How a panel draws its query.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelKind {
    /// Lines over the dashboard's time range.
    #[default]
    Timeseries,
    /// One big number: the latest value.
    Stat,
    /// The latest value of each series, one row each.
    Table,
}

/// One panel: a PromQL query and how to show it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricsPanel {
    pub title: String,
    #[serde(rename = "type", default)]
    pub kind: PanelKind,
    pub query: String,
    /// Shown after values, such as `req/s` or `%`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// The plain amount behind a percentage, for the hover text: one series for each name that a
    /// line of `query` starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    /// `bytes`, `cores` or any other unit of `usage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_unit: Option<String>,
    /// Columns out of 12; default 6, so two panels share a row.
    #[serde(default = "half")]
    pub width: u8,
}

fn half() -> u8 {
    6
}

/// A dashboard file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricsDashboard {
    pub title: String,
    /// Pins the dashboard to one environment; unset follows the one picked on the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// How far back panels look: `30s`, `15m`, `6h`, `7d`.
    #[serde(default = "an_hour")]
    pub range: String,
    /// Seconds between refreshes while it shows; 0 turns it off.
    #[serde(default)]
    pub refresh_secs: u32,
    pub panels: Vec<MetricsPanel>,
}

fn an_hour() -> String {
    "1h".into()
}

/// `15m` → 900. Units: s, m, h, d, w.
pub fn duration_secs(text: &str) -> Option<u64> {
    let t = text.trim();
    let unit = t.chars().last()?;
    let n: u64 = t[..t.len() - unit.len_utf8()].parse().ok()?;
    let mul = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3_600,
        'd' => 86_400,
        'w' => 604_800,
        _ => return None,
    };
    n.checked_mul(mul).filter(|s| *s > 0)
}

impl MetricsDashboard {
    pub fn range_secs(&self) -> u64 {
        duration_secs(&self.range).unwrap_or(3_600)
    }

    /// A step that gives about 200 points over the range, never under 15 s.
    pub fn step_secs(&self) -> u32 {
        u32::try_from((self.range_secs() / 200).max(15)).unwrap_or(u32::MAX)
    }
}

/// Reads and checks one dashboard. Errors start with `file_name`.
pub fn parse_dashboard(yaml: &str, file_name: &str) -> Result<MetricsDashboard, String> {
    let d: MetricsDashboard =
        serde_saphyr::from_str(yaml).map_err(|e| format!("{file_name}: {e}"))?;
    let bad = |m: String| Err(format!("{file_name}: {m}"));
    if d.title.trim().is_empty() {
        return bad("title must not be empty".into());
    }
    if duration_secs(&d.range).is_none() {
        return bad(format!(
            "range \"{}\" is not a duration such as 15m, 6h or 7d",
            d.range
        ));
    }
    for (i, p) in d.panels.iter().enumerate() {
        if p.query.trim().is_empty() {
            return bad(format!(
                "panels[{i}] ({}): query must not be empty",
                p.title
            ));
        }
        if !(1..=12).contains(&p.width) {
            return bad(format!("panels[{i}] ({}): width must be 1 to 12", p.title));
        }
    }
    Ok(d)
}

/// Every Prometheus dashboard (`*.yaml` and `*.yml`) in `dir`, by file name, each parsed or with
/// its error. Log dashboard files (`kind: logs`) are left out. A missing folder means none.
pub fn load_dashboards(dir: &Path) -> Vec<(PathBuf, Result<MetricsDashboard, String>)> {
    yaml_files(dir)
        .into_iter()
        .filter(|(_, text)| !text.as_ref().is_ok_and(|t| is_logs(t)))
        .map(|(p, text)| {
            let name = file_name(&p);
            let parsed = text.and_then(|t| parse_dashboard(&t, &name));
            (p, parsed)
        })
        .collect()
}

/// The log dashboards (`kind: logs`) in `dir`, by file name, each parsed or with its error.
pub fn load_log_dashboards(dir: &Path) -> Vec<(PathBuf, Result<Dashboard, String>)> {
    yaml_files(dir)
        .into_iter()
        .filter_map(|(p, text)| {
            let text = text.ok().filter(|t| is_logs(t))?;
            let name = file_name(&p);
            let parsed = serde_saphyr::from_str::<LogFile>(&text)
                .map(|f| Dashboard {
                    name: f.title,
                    panels: f.panels,
                })
                .map_err(|e| format!("{name}: {e}"));
            Some((p, parsed))
        })
        .collect()
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn yaml_files(dir: &Path) -> Vec<(PathBuf, Result<String, String>)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("yaml") || x.eq_ignore_ascii_case("yml"))
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", file_name(&p)));
            (p, text)
        })
        .collect()
}

/// Whether a file says `kind: logs`; a broken file counts as Prometheus, so its tab shows the error.
fn is_logs(text: &str) -> bool {
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        kind: Option<String>,
    }
    serde_saphyr::from_str::<Head>(text).is_ok_and(|h| h.kind.as_deref() == Some("logs"))
}

/// A log dashboard on disk: the pods and logs panels `devops.dashboards` held before.
#[derive(Serialize, Deserialize)]
struct LogFile {
    kind: String,
    title: String,
    #[serde(default)]
    panels: Vec<Panel>,
}

/// The comment lines a file starts with, kept when the app writes it again.
fn leading_comments(path: &Path) -> String {
    std::fs::read_to_string(path)
        .map(|t| {
            t.lines()
                .take_while(|l| l.starts_with('#'))
                .map(|l| format!("{l}\n"))
                .collect()
        })
        .unwrap_or_default()
}

/// Writes a Prometheus dashboard after checking it reads back; the file's leading comments stay.
pub fn save_dashboard(path: &Path, d: &MetricsDashboard) -> Result<(), String> {
    let name = file_name(path);
    let yaml = serde_saphyr::to_string(d).map_err(|e| format!("{name}: {e}"))?;
    parse_dashboard(&yaml, &name)?;
    write(path, &(leading_comments(path) + &yaml)).map_err(|e| format!("{name}: {e}"))
}

/// Writes a log dashboard as a `kind: logs` file.
pub fn save_log_dashboard(path: &Path, d: &Dashboard) -> Result<(), String> {
    let name = file_name(path);
    let file = LogFile {
        kind: "logs".into(),
        title: d.name.clone(),
        panels: d.panels.clone(),
    };
    let yaml = serde_saphyr::to_string(&file).map_err(|e| format!("{name}: {e}"))?;
    write(path, &(leading_comments(path) + &yaml)).map_err(|e| format!("{name}: {e}"))
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

/// A file in `dir` for a new dashboard called `title` that no file has yet: `api-health.yaml`,
/// then `api-health-2.yaml`.
pub fn new_dashboard_path(dir: &Path, title: &str) -> PathBuf {
    let slug: String = title
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() {
        "dashboard".into()
    } else {
        slug
    };
    (1..)
        .map(|n| match n {
            1 => dir.join(format!("{slug}.yaml")),
            n => dir.join(format!("{slug}-{n}.yaml")),
        })
        .find(|p| !p.exists())
        .unwrap_or_else(|| dir.join(format!("{slug}.yaml")))
}

/// Moves the old `devops.dashboards` list into `kind: logs` files in `dir`, one each.
pub fn migrate_log_dashboards(list: &[Dashboard], dir: &Path) -> Result<Vec<PathBuf>, String> {
    list.iter()
        .map(|d| {
            let path = new_dashboard_path(dir, &d.name);
            save_log_dashboard(&path, d).map(|()| path)
        })
        .collect()
}

/// Puts `items` in the order `order` names their files (`devops.dashboard_order`); files it does
/// not name keep their place after, by name.
pub fn sort_by_order<T>(items: &mut [(PathBuf, T)], order: &[String]) {
    items.sort_by_key(|(p, _)| {
        let name = file_name(p);
        (
            order.iter().position(|o| *o == name).unwrap_or(usize::MAX),
            name,
        )
    });
}

/// Moves a dashboard file into `<data>/backups/deleted-dashboards/`, so deleting can be undone by
/// moving it back. Returns where it went.
pub fn delete_dashboard(file: &Path, data_dir: &Path, stamp: &str) -> std::io::Result<PathBuf> {
    let dir = data_dir.join("backups").join("deleted-dashboards");
    std::fs::create_dir_all(&dir)?;
    let stem = file
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let ext = file
        .extension()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let to = dir.join(format!("{stem}-{stamp}.{ext}"));
    std::fs::rename(file, &to)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    const API: &str = "title: API health
environment: staging
range: 6h
refresh_secs: 30
panels:
  - title: Requests per second
    query: sum(rate(http_requests_total[5m])) by (status)
    unit: req/s
  - title: Error rate
    type: stat
    query: sum(rate(http_requests_total{status=~\"5..\"}[5m]))
    width: 3
  - title: Pods up
    type: table
    query: up{job=\"api\"}
    width: 12
";

    #[test]
    fn a_dashboard_reads_with_defaults() {
        let d = parse_dashboard(API, "api.yaml").unwrap();
        assert_eq!(d.environment.as_deref(), Some("staging"));
        assert_eq!(d.range_secs(), 6 * 3_600);
        assert_eq!(d.step_secs(), 108);
        assert_eq!(d.panels[0].kind, PanelKind::Timeseries);
        assert_eq!(d.panels[0].width, 6);
        assert_eq!(d.panels[1].kind, PanelKind::Stat);
        assert_eq!(d.panels[2].kind, PanelKind::Table);
        let small = parse_dashboard("title: x\npanels: []\n", "x.yaml").unwrap();
        assert_eq!(
            (small.range_secs(), small.step_secs(), small.refresh_secs),
            (3_600, 18, 0)
        );
        let back = serde_saphyr::to_string(&d).unwrap();
        assert_eq!(parse_dashboard(&back, "api.yaml").unwrap(), d);
    }

    #[test]
    fn durations_read_their_unit() {
        assert_eq!(duration_secs("30s"), Some(30));
        assert_eq!(duration_secs("15m"), Some(900));
        assert_eq!(duration_secs("7d"), Some(604_800));
        assert_eq!(duration_secs("2w"), Some(1_209_600));
        for bad in ["", "m", "0h", "5y", "1.5h", "h5"] {
            assert_eq!(duration_secs(bad), None, "{bad}");
        }
    }

    #[test]
    fn bad_dashboards_say_what_is_wrong() {
        for (yaml, want) in [
            ("title: [", "x.yaml: "),
            ("title: \"\"\npanels: []\n", "title must not be empty"),
            ("title: t\nrange: soon\npanels: []\n", "range \"soon\""),
            (
                "title: t\npanels:\n  - { title: p, query: \" \" }\n",
                "panels[0] (p): query",
            ),
            (
                "title: t\npanels:\n  - { title: p, query: up, width: 13 }\n",
                "width must be 1 to 12",
            ),
            (
                "title: t\npanels:\n  - { title: p, type: pie, query: up }\n",
                "x.yaml: ",
            ),
        ] {
            let e = parse_dashboard(yaml, "x.yaml").unwrap_err();
            assert!(
                e.starts_with("x.yaml: ") && e.contains(want),
                "{yaml:?} gave {e}"
            );
        }
    }

    #[test]
    fn a_folder_loads_its_yaml_files_in_name_order() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.yml"), "title: B\npanels: []\n").unwrap();
        std::fs::write(dir.path().join("a.yaml"), API).unwrap();
        std::fs::write(dir.path().join("c.yaml"), "title: \"\"\npanels: []\n").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "ignored").unwrap();
        let got = load_dashboards(dir.path());
        let names: Vec<String> = got
            .iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.yaml", "b.yml", "c.yaml"]);
        assert_eq!(got[0].1.as_ref().unwrap().title, "API health");
        assert!(got[2].1.as_ref().unwrap_err().starts_with("c.yaml: "));
        assert!(load_dashboards(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn a_deleted_dashboard_goes_to_the_backups_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dashboards").join("api.yaml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, API).unwrap();
        let to = delete_dashboard(&file, &dir.path().join("data"), "20261222-170000").unwrap();
        assert!(!file.exists());
        assert!(to.ends_with("backups/deleted-dashboards/api-20261222-170000.yaml"));
        assert_eq!(std::fs::read_to_string(to).unwrap(), API);
    }

    #[test]
    fn a_saved_dashboard_reads_back_the_same_and_keeps_its_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.yaml");
        std::fs::write(&path, format!("# Hand notes\n# more\n{API}")).unwrap();
        let mut d = parse_dashboard(API, "api.yaml").unwrap();
        d.title = "API".into();
        d.panels[0].unit = None;
        d.panels.swap(0, 2);
        save_dashboard(&path, &d).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Hand notes\n# more\n"), "{text}");
        assert_eq!(load_dashboards(dir.path())[0].1.as_ref().unwrap(), &d);
        // A bad edit is refused and the file stays as it was.
        d.panels[0].width = 0;
        assert!(save_dashboard(&path, &d).unwrap_err().contains("width"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn the_old_dashboards_list_moves_to_log_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("api.yaml"), API).unwrap();
        let old: crate::DevopsConfig = serde_saphyr::from_str(
            "dashboards:\n  - name: Doors API\n    panels:\n      - { type: pods, namespace: doors }\n      - { type: logs, title: Errors, filter: ERROR }\n  - name: Doors API\n    panels: []\n",
        )
        .unwrap();
        let paths = migrate_log_dashboards(&old.dashboards, dir.path()).unwrap();
        let names: Vec<String> = paths.iter().map(|p| file_name(p)).collect();
        assert_eq!(names, ["doors-api.yaml", "doors-api-2.yaml"]);
        let logs = load_log_dashboards(dir.path());
        assert_eq!(logs.len(), 2);
        let first = logs.iter().find(|(p, _)| *p == paths[0]).unwrap();
        assert_eq!(first.1.as_ref().unwrap(), &old.dashboards[0]);
        // Log files are not Prometheus dashboards.
        let prom = load_dashboards(dir.path());
        assert_eq!(prom.len(), 1);
        assert_eq!(prom[0].1.as_ref().unwrap().title, "API health");
    }

    #[test]
    fn new_files_get_free_names_and_tabs_follow_the_saved_order() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            file_name(&new_dashboard_path(dir.path(), "  API / health! ")),
            "api-health.yaml"
        );
        assert_eq!(
            file_name(&new_dashboard_path(dir.path(), "***")),
            "dashboard.yaml"
        );
        std::fs::write(dir.path().join("api-health.yaml"), "x").unwrap();
        assert_eq!(
            file_name(&new_dashboard_path(dir.path(), "API health")),
            "api-health-2.yaml"
        );
        let mut items: Vec<(PathBuf, ())> = ["a.yaml", "b.yaml", "c.yaml", "d.yaml"]
            .iter()
            .map(|n| (PathBuf::from(n), ()))
            .collect();
        sort_by_order(
            &mut items,
            &["c.yaml".into(), "a.yaml".into(), "gone.yaml".into()],
        );
        let got: Vec<String> = items.iter().map(|(p, _)| file_name(p)).collect();
        assert_eq!(got, ["c.yaml", "a.yaml", "b.yaml", "d.yaml"]);
    }
}
