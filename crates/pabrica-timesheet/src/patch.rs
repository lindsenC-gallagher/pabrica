//! Edits `config.yml` in place, so the comments and layout a person wrote stay.

use indexmap::IndexMap;
use serde::Serialize;

use crate::ConfigFile;

/// `text`, which reads as `old`, changed to read as `new`; only the lines that differ change.
/// `None` when the file is laid out in a way this cannot edit.
pub fn patch_config(text: &str, old: &ConfigFile, new: &ConfigFile) -> Option<String> {
    let crlf = text.contains("\r\n");
    let mut out = text.replace("\r\n", "\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if !old.same_tasks(new) {
        let (was, now): (Vec<_>, Vec<_>) = (old.tasks.iter().collect(), new.tasks.iter().collect());
        out = edit_items(
            &out,
            "tasks",
            &was,
            &now,
            |a, b| a.0 == b.0,
            |t| yaml(&IndexMap::from([*t])),
        )?;
    }
    if old.events != new.events {
        out = edit_items(
            &out,
            "events",
            &old.events,
            &new.events,
            |_, _| false,
            |r| yaml(&[r]),
        )?;
    }
    if old.ignore_tasks != new.ignore_tasks {
        let (was, now) = (&old.ignore_tasks, &new.ignore_tasks);
        out = edit_items(&out, "ignore_tasks", was, now, |_, _| false, |n| yaml(&[n]))?;
    }
    if old.custom_order != new.custom_order {
        out = set_flag(&out, "custom_order", new.custom_order);
    }
    // The check that makes the line edits safe: the result must read as exactly what was asked.
    let read: ConfigFile = serde_saphyr::from_str(&out).ok()?;
    if !read.same(new) {
        return None;
    }
    Some(if crlf { out.replace('\n', "\r\n") } else { out })
}

fn yaml(v: &impl Serialize) -> Option<String> {
    serde_saphyr::to_string(v).ok()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Blank, or only a comment.
fn is_note(line: &str) -> bool {
    let t = line.trim_start();
    t.trim_end().is_empty() || t.starts_with('#')
}

/// The lines of top-level `key`: its own line, and the end of what is under it.
fn section(lines: &[&str], key: &str) -> Option<(usize, usize)> {
    let is_key = |l: &&str| {
        l.strip_prefix(key)
            .is_some_and(|r| r.trim_start().starts_with(':'))
    };
    let start = lines.iter().position(is_key)?;
    let mut end = start + 1;
    for (i, l) in lines.iter().enumerate().skip(start + 1) {
        if is_note(l) {
            // One at the left edge belongs to what follows, unless more of this section does.
            continue;
        }
        if !l.starts_with([' ', '-']) {
            break;
        }
        end = i + 1;
    }
    // Comments set deeper than the items belong to the last one.
    if let Some(first) = lines[start + 1..end].iter().find(|l| !is_note(l)) {
        let deeper = |l: &&&str| !l.trim().is_empty() && is_note(l) && indent(l) > indent(first);
        end += lines[end..].iter().take_while(deeper).count();
    }
    Some((start, end))
}

/// The comment ending a line, with the space before it.
fn end_comment(line: &str) -> &str {
    line.trim_end()
        .find(" #")
        .map_or("", |i| line[i..].trim_end())
}

fn set_flag(text: &str, key: &str, on: bool) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    match section(&lines, key) {
        Some((at, _)) => {
            let line = format!("{key}: {on}{}\n", end_comment(lines[at]));
            [&lines[..at].concat(), &line, &lines[at + 1..].concat()]
                .map(String::as_str)
                .concat()
        }
        None => format!("{text}{key}: {on}\n"),
    }
}

/// One item of a section: the comments above it, then its own lines.
#[derive(Default)]
struct Item {
    lead: String,
    body: String,
}

/// The items under a section's key, their indent, and the comments after the last one.
fn split_items(lines: &[&str]) -> Option<(Vec<Item>, usize, String)> {
    let Some(first) = lines.iter().find(|l| !is_note(l)) else {
        return Some((Vec::new(), 2, lines.concat()));
    };
    let (at, list) = (indent(first), first.trim_start().starts_with('-'));
    let mut items: Vec<Item> = Vec::new();
    let mut notes: Vec<&str> = Vec::new();
    for l in lines {
        if is_note(l) {
            notes.push(l);
            continue;
        }
        let starts = indent(l) == at && l[at..].starts_with('-') == list;
        if starts {
            // Comments set deeper than the items belong to the one above.
            let deeper = |n: &&&str| !n.trim().is_empty() && indent(n) > at;
            let own = notes.iter().take_while(deeper).count();
            if let Some(last) = items.last_mut() {
                last.body.extend(notes.drain(..own));
            }
            items.push(Item {
                lead: notes.concat(),
                body: (*l).to_owned(),
            });
        } else {
            let last = items.last_mut()?;
            last.body.extend(notes.iter().copied());
            last.body.push_str(l);
        }
        notes.clear();
    }
    let own = (notes.iter())
        .take_while(|n| !n.trim().is_empty() && indent(n) > at)
        .count();
    if let Some(last) = items.last_mut() {
        last.body.extend(notes.drain(..own));
    }
    Some((items, at, notes.concat()))
}

/// Rewrites a section's items as `now`. An unchanged item keeps its lines wherever it goes; a
/// changed one (`same` item, new value) keeps the comments above it.
fn edit_items<T: PartialEq>(
    text: &str,
    key: &str,
    was: &[T],
    now: &[T],
    same: impl Fn(&T, &T) -> bool,
    render: impl Fn(&T) -> Option<String>,
) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (start, end) = section(&lines, key).unwrap_or((lines.len(), lines.len()));
    let body = lines.get(start + 1..end).unwrap_or_default();
    let (mut items, at, mut tail) = split_items(body)?;
    // `key: [a, b]` on one line has no items to keep; anything else must match what was read.
    if items.len() != was.len() && !items.is_empty() {
        return None;
    }
    let mut from: Vec<Option<usize>> = Vec::new();
    for n in now {
        let free = |i: &usize| !from.contains(&Some(*i));
        let find = |f: &dyn Fn(&T) -> bool| (0..items.len()).filter(free).find(|i| f(&was[*i]));
        let i = find(&|w| w == n).or_else(|| find(&|w| same(w, n)));
        from.push(i);
    }
    // A removed item's comments may be about the ones below it, so they move there.
    for i in (0..items.len()).rev().filter(|i| !from.contains(&Some(*i))) {
        let lead = std::mem::take(&mut items[i].lead);
        if lead.contains('#') {
            match (i + 1..items.len()).find(|j| from.contains(&Some(*j))) {
                Some(j) => items[j].lead.insert_str(0, &lead),
                None => tail.insert_str(0, &lead),
            }
        }
    }
    let note = lines.get(start).map_or("", |l| end_comment(l));
    let none = if now.is_empty() { " []" } else { "" };
    let mut out = format!("{}{key}:{none}{note}\n", lines[..start].concat());
    for (n, i) in now.iter().zip(from) {
        let kept = i.map(|i| std::mem::take(&mut items[i]));
        let lead = kept.as_ref().map_or("", |k| k.lead.as_str());
        out.push_str(lead);
        match (&kept, i) {
            (Some(k), Some(i)) if was[i] == *n => out.push_str(&k.body),
            _ => {
                for l in render(n)?.lines() {
                    out.push_str(&format!("{:at$}{l}\n", ""));
                }
            }
        }
    }
    out.push_str(&tail);
    out.push_str(&lines.get(end..).unwrap_or_default().concat());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventRule, MatchRule, parse_config};

    const TEXT: &str = "# Mine
version: 1
timezone: UTC
tasks: # in my order
  # Fills the rest
  labour: { name: Labour, residual_fill: true }

  # Every Tuesday
  club:
    name: Book Club
    # not in July
  holiday: { name: Holiday, is_public_holiday: true }
  # end of tasks

# Rules
events:
- match: { type: contains, value: lunch } # never
  ignore: true
# Books
- match: { type: contains, value: book }
  task: club
";

    fn read(text: &str) -> ConfigFile {
        parse_config(text, "config.yml").unwrap().file
    }

    fn edit(text: &str, f: impl FnOnce(&mut ConfigFile)) -> String {
        let old = read(text);
        let mut new = old.clone();
        f(&mut new);
        let out = patch_config(text, &old, &new).expect("edited in place");
        assert!(read(&out).same(&new));
        out
    }

    fn rule(value: &str) -> EventRule {
        EventRule {
            matcher: MatchRule::Contains(value.into()),
            task: Some("club".into()),
            ignore: false,
        }
    }

    #[test]
    fn a_moved_task_takes_its_comments_and_nothing_else_changes() {
        let out = edit(TEXT, |f| assert!(f.move_task("club", false)));
        let want = TEXT.replace(
            "  # Fills the rest
  labour: { name: Labour, residual_fill: true }

  # Every Tuesday
  club:
    name: Book Club
    # not in July
",
            "
  # Every Tuesday
  club:
    name: Book Club
    # not in July
  # Fills the rest
  labour: { name: Labour, residual_fill: true }
",
        );
        assert_eq!(out, format!("{want}custom_order: true\n"));
    }

    #[test]
    fn a_new_rule_and_an_ignored_name_add_only_their_own_lines() {
        let out = edit(TEXT, |f| {
            f.events.insert(0, rule("page: one"));
            f.toggle_ignored("Book Club");
        });
        let mut rest: Vec<&str> = out.lines().collect();
        for l in TEXT.lines() {
            let i = rest.iter().position(|r| *r == l).expect(l);
            rest.remove(i);
        }
        assert!(rest.len() <= 7, "{rest:?}");
        // Taken back out, the list stays as an empty one.
        let back = edit(&out, |f| assert!(!f.toggle_ignored("book club")));
        assert!(back.contains("ignore_tasks: []\n"), "{back}");
        edit(&back, |f| assert!(f.toggle_ignored("Book Club")));
    }

    #[test]
    fn a_deeper_note_under_the_last_item_goes_with_it() {
        let text = "version: 1
timezone: UTC
tasks:
  labour: { name: Labour, residual_fill: true }
  holiday: { name: Holiday, is_public_holiday: true }
  club:
    name: Book Club
    # not in July
# Rules
events: []
";
        let moved = edit(text, |f| assert!(f.move_task("club", false)));
        let club = "  club:\n    name: Book Club\n    # not in July\n  holiday:";
        assert!(moved.contains(club), "{moved}");
        let removed = edit(text, |f| {
            crate::oneplan::remove_task(f, "club", None);
        });
        assert!(!removed.contains("July"), "{removed}");
        assert!(removed.contains("# Rules\nevents:"), "{removed}");
    }

    #[test]
    fn a_removed_task_leaves_every_other_comment() {
        let out = edit(TEXT, |f| {
            crate::oneplan::remove_task(f, "club", None);
        });
        for note in [
            "# Mine",
            "# Fills the rest",
            "# end of tasks",
            "# never",
            "# Books",
        ] {
            assert!(out.contains(note), "lost {note}:\n{out}");
        }
        assert!(!out.contains("Book Club"));
    }

    #[test]
    fn one_line_lists_and_windows_line_ends_are_edited_too() {
        let text = "version: 1\ntimezone: UTC\ntasks:\n  l: { name: L, residual_fill: true }\n  c: { name: C }\n  h: { name: H, is_public_holiday: true }\nevents: [] # none yet\nignore_tasks: [Old, C]\n";
        let out = edit(&text.replace('\n', "\r\n"), |f| {
            f.events.push(EventRule {
                task: Some("c".into()),
                ..rule("x")
            });
            f.toggle_ignored("Old");
        });
        assert!(out.contains("events: # none yet\r\n"), "{out}");
        assert!(!out.replace("\r\n", "").contains('\n'), "{out}");
    }

    #[test]
    fn a_layout_it_cannot_edit_is_refused_not_broken() {
        let text = "version: 1\ntimezone: UTC\ntasks: { l: { name: L, residual_fill: true },\n  h: { name: H, is_public_holiday: true } }\n";
        let old = read(text);
        let mut new = old.clone();
        assert!(new.move_task("h", false));
        assert_eq!(patch_config(text, &old, &new), None);
    }
}
