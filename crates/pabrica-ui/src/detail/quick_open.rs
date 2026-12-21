//! Quick open (`Ctrl+P`) for the Files tab: every file under the row's folder, ranked by a fuzzy
//! match on its path.

use std::path::Path;

/// Quick open lists no more files than this.
const MAX_FILES: usize = 50_000;
/// How many matches the list shows.
pub const SHOWN: usize = 50;

/// One match: a path under the folder (with `/`) and the byte offsets of its matched characters.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub rel: String,
    pub at: Vec<usize>,
}

/// Every file under `root` as a `/` path, leaving out the folders the tree leaves out.
pub fn list_files(root: &Path, skip: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = dirs.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let rel = format!("{prefix}{name}");
            match e.file_type() {
                Ok(t) if t.is_dir() && !skip.contains(&name.as_str()) => {
                    dirs.push((e.path(), format!("{rel}/")))
                }
                Ok(t) if t.is_file() => out.push(rel),
                _ => {}
            }
            if out.len() >= MAX_FILES {
                return out;
            }
        }
    }
    out.sort();
    out
}

fn is_sep(c: char) -> bool {
    matches!(c, '/' | '\\' | '_' | '-' | '.' | ' ')
}

/// How well `path` matches `query` (spaces ignored, any case), with the byte offsets of the
/// characters it matched; `None` when `query` is not a subsequence of `path`. Matches at the start
/// of a word, runs of matched characters and matches in the file name score higher.
pub fn fuzzy_path(path: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    let q: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let chars: Vec<(usize, char)> = path.char_indices().collect();
    let lower: Vec<char> = chars
        .iter()
        .map(|(_, c)| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let (n, m) = (chars.len(), q.len());
    // Cheap reject before the table.
    let mut it = lower.iter();
    if !q.iter().all(|c| it.any(|h| h == c)) {
        return None;
    }
    let name_at = chars
        .iter()
        .rposition(|(_, c)| matches!(c, '/' | '\\'))
        .map_or(0, |i| i + 1);
    let bonus = |j: usize| -> i32 {
        let (c, prev) = (chars[j].1, j.checked_sub(1).map(|p| chars[p].1));
        let word = match prev {
            None => 8,
            Some(p) if is_sep(p) => 8,
            Some(p) if c.is_uppercase() && p.is_lowercase() => 6,
            _ => 0,
        };
        word + if j >= name_at { 2 } else { 0 }
    };
    const NONE: i32 = i32::MIN / 2;
    let mut score = vec![NONE; m * n];
    let mut back = vec![usize::MAX; m * n];
    for i in 0..m {
        // The best of the previous row two or more places back: a match after a gap.
        let mut gap = (NONE, usize::MAX);
        for j in i..n {
            if i > 0 && j >= 2 && score[(i - 1) * n + j - 2] > gap.0 {
                gap = (score[(i - 1) * n + j - 2], j - 2);
            }
            if lower[j] != q[i] {
                continue;
            }
            let here = 1 + bonus(j);
            if i == 0 {
                score[j] = here;
                continue;
            }
            let run = score[(i - 1) * n + j - 1];
            let (mut best, mut from) = (NONE, usize::MAX);
            if run > NONE {
                (best, from) = (run + here + 5, j - 1);
            }
            if gap.0 > NONE && gap.0 + here - 1 > best {
                (best, from) = (gap.0 + here - 1, gap.1);
            }
            if from != usize::MAX {
                score[i * n + j] = best;
                back[i * n + j] = from;
            }
        }
    }
    let last = (m - 1) * n;
    let (mut j, best) = (0..n)
        .map(|j| (j, score[last + j]))
        .filter(|(_, s)| *s > NONE)
        .max_by_key(|&(j, s)| (s, std::cmp::Reverse(j)))?;
    let mut at = vec![0; m];
    for i in (0..m).rev() {
        at[i] = chars[j].0;
        j = back[i * n + j];
    }
    Some((best, at))
}

/// The best `limit` matches for `query`: highest score first, then the shorter path.
pub fn rank(files: &[String], query: &str, limit: usize) -> Vec<Hit> {
    let mut hits: Vec<(i32, &String, Vec<usize>)> = files
        .iter()
        .filter_map(|f| fuzzy_path(f, query).map(|(s, at)| (s, f, at)))
        .collect();
    hits.sort_by(|a, b| {
        (b.0.cmp(&a.0))
            .then(a.1.len().cmp(&b.1.len()))
            .then(a.1.cmp(b.1))
    });
    hits.into_iter()
        .take(limit)
        .map(|(_, rel, at)| Hit {
            rel: rel.clone(),
            at,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(files: &[&str], q: &str) -> Vec<String> {
        let files: Vec<String> = files.iter().map(|s| s.to_string()).collect();
        rank(&files, q, SHOWN).into_iter().map(|h| h.rel).collect()
    }

    #[test]
    fn matches_are_subsequences_in_any_case() {
        assert!(fuzzy_path("src/main.rs", "xyz").is_none());
        assert!(fuzzy_path("src/main.rs", "nm").is_none(), "order counts");
        assert_eq!(fuzzy_path("src/main.rs", "MAIN").unwrap().1, [4, 5, 6, 7]);
        assert_eq!(fuzzy_path("a/b", " ").unwrap(), (0, vec![]));
    }

    #[test]
    fn word_starts_runs_and_the_file_name_rank_first() {
        assert_eq!(
            order(&["src/domain/maintenance.rs", "src/main.rs"], "main"),
            ["src/main.rs", "src/domain/maintenance.rs"],
            "a tie goes to the shorter path"
        );
        assert_eq!(
            order(&["src/favicon.rs", "src/files_view.rs"], "fv"),
            ["src/files_view.rs", "src/favicon.rs"],
            "word starts beat letters inside a word"
        );
        assert_eq!(
            order(&["files/other.rs", "other/files.rs"], "files"),
            ["other/files.rs", "files/other.rs"],
            "the file name beats a folder"
        );
        assert_eq!(
            order(
                &["crates/ui/src/detail/files.rs", "fixtures/large.rs"],
                "files"
            ),
            ["crates/ui/src/detail/files.rs", "fixtures/large.rs"],
            "a run beats scattered letters"
        );
        assert_eq!(
            order(&["src/BoardView.tsx", "src/abovebird.tsx"], "bv"),
            ["src/BoardView.tsx", "src/abovebird.tsx"],
            "camel case humps count as word starts"
        );
    }

    #[test]
    fn the_list_is_capped_and_an_empty_query_keeps_every_file() {
        let files: Vec<String> = (0..80).map(|i| format!("f{i}.rs")).collect();
        assert_eq!(rank(&files, "", SHOWN).len(), SHOWN);
        let f7 = rank(&files, "f7", 100);
        assert_eq!(f7.len(), 17, "f7, f70 to f79, and f17 to f67");
        assert_eq!(f7[0].rel, "f7.rs");
    }

    #[test]
    fn files_are_listed_with_slashes_skipping_build_output() {
        let root = std::env::temp_dir().join(format!("pabrica-quick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["src/deep", "target/debug"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["src/deep/a.rs", "target/debug/x.exe", "README.md"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        assert_eq!(
            list_files(&root, &["target"]),
            ["README.md", "src/deep/a.rs"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
