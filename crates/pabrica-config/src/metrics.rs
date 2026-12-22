//! Prometheus dashboards, one YAML file each under `<config>/dashboards/`, so they can be edited
//! by hand, reviewed in git and backed up with chezmoi. Each DevOps environment's
//! `prometheus_url` is the data source; `prometheus:<env>` names a token entry, not read yet.

use std::path::{Path, PathBuf};

use pabrica_core::SecretKey;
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

/// Every `*.yaml` and `*.yml` in `dir`, by file name, each parsed or with its error. A missing
/// folder means no dashboards.
pub fn load_dashboards(dir: &Path) -> Vec<(PathBuf, Result<MetricsDashboard, String>)> {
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
            let name = p
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let parsed = std::fs::read_to_string(&p)
                .map_err(|e| format!("{name}: {e}"))
                .and_then(|text| parse_dashboard(&text, &name));
            (p, parsed)
        })
        .collect()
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
}
