//! Pure rules behind the Todo page: grouping, filtering, labels and input parsing.

use std::collections::HashMap;

use chrono::{Datelike, Duration, FixedOffset};
use pabrica_core::{
    EntityRef, PrRef, Reminder, ReminderWhen, RowId, TaskId, Timestamp, Todo, TodoId, TodoSection,
    TodoView, parse_quick_add, reminder_due_at, todo_section,
};

/// "Due soon" is a todo due within this many minutes.
pub const DUE_SOON_MINS: i64 = 120;

pub const SECTIONS: [TodoSection; 5] = [
    TodoSection::Overdue,
    TodoSection::Today,
    TodoSection::Upcoming,
    TodoSection::NoDate,
    TodoSection::Done,
];

pub fn section_label(s: TodoSection) -> &'static str {
    match s {
        TodoSection::Overdue => "Overdue",
        TodoSection::Today => "Today",
        TodoSection::Upcoming => "Upcoming",
        TodoSection::NoDate => "No date",
        TodoSection::Done => "Done",
    }
}

/// One list section and its todos, in display order.
#[derive(Debug)]
pub struct Group<'a> {
    pub section: TodoSection,
    pub items: Vec<&'a TodoView>,
}

/// True when the filter text is in the title, body or a link.
pub fn matches(t: &TodoView, text: &str) -> bool {
    let text = text.trim().to_lowercase();
    text.is_empty()
        || t.todo.title.to_lowercase().contains(&text)
        || t.todo.body_md.to_lowercase().contains(&text)
        || t.todo
            .links
            .iter()
            .any(|l| l.key().to_lowercase().contains(&text))
}

/// Filters and groups todos into the page's sections. Empty sections are left out.
pub fn group<'a>(
    todos: &'a [TodoView],
    text: &str,
    now: Timestamp,
    tz: FixedOffset,
) -> Vec<Group<'a>> {
    SECTIONS
        .iter()
        .filter_map(|&section| {
            let mut items: Vec<&TodoView> = todos
                .iter()
                .filter(|t| todo_section(&t.todo, now, tz) == section && matches(t, text))
                .collect();
            match section {
                TodoSection::Done => items.sort_by_key(|t| std::cmp::Reverse(t.todo.done_at)),
                TodoSection::NoDate => items.sort_by_key(|t| (t.todo.order, t.todo.created_at)),
                _ => items.sort_by_key(|t| (t.todo.due_at, t.todo.order)),
            }
            (!items.is_empty()).then_some(Group { section, items })
        })
        .collect()
}

/// The todos the keyboard walks through, top to bottom. Done only counts when expanded.
pub fn nav_order(groups: &[Group<'_>], done_open: bool) -> Vec<TodoId> {
    groups
        .iter()
        .filter(|g| done_open || g.section != TodoSection::Done)
        .flat_map(|g| g.items.iter().map(|t| t.todo.id.clone()))
        .collect()
}

/// The id `delta` steps from `current`, clamped to the ends. No selection picks the first.
pub fn step(order: &[TodoId], current: Option<&TodoId>, delta: isize) -> Option<TodoId> {
    let pos = current.and_then(|c| order.iter().position(|id| id == c));
    let next = match pos {
        None => 0,
        Some(p) => (p as isize + delta).clamp(0, order.len() as isize - 1) as usize,
    };
    order.get(next).cloned()
}

/// Overdue plus due today, for the sidebar badge.
pub fn badge_count(todos: &[Todo], now: Timestamp, tz: FixedOffset) -> usize {
    todos
        .iter()
        .filter(|t| {
            matches!(
                todo_section(t, now, tz),
                TodoSection::Overdue | TodoSection::Today
            )
        })
        .count()
}

pub fn is_due_soon(t: &Todo, now: Timestamp) -> bool {
    !t.is_done()
        && t.due_at
            .is_some_and(|d| d >= now && d - now <= Duration::minutes(DUE_SOON_MINS))
}

/// A short due label: "15:00", "Tomorrow 09:00", "Fri 15:00", "18 Jan", "3 Feb 2028".
pub fn due_label(due: Timestamp, now: Timestamp, tz: FixedOffset) -> String {
    let d = due.with_timezone(&tz);
    let today = now.with_timezone(&tz).date_naive();
    let days = (d.date_naive() - today).num_days();
    match days {
        0 => d.format("%H:%M").to_string(),
        1 => d.format("Tomorrow %H:%M").to_string(),
        -1 => d.format("Yesterday %H:%M").to_string(),
        2..=6 => d.format("%a %H:%M").to_string(),
        _ if d.year() == today.year() => d.format("%-d %b").to_string(),
        _ => d.format("%-d %b %Y").to_string(),
    }
}

/// Parses reminder input: "30m before", "1 hour before", "2d before", or a date such as
/// "fri 9am" or "in 2 hours".
pub fn parse_reminder(text: &str, now: Timestamp, tz: FixedOffset) -> Option<ReminderWhen> {
    let lower = text.trim().to_lowercase();
    let before = lower
        .strip_suffix("before due")
        .or_else(|| lower.strip_suffix("before"));
    if let Some(amount) = before {
        return parse_minutes(amount.trim()).map(|minutes| ReminderWhen::BeforeDue { minutes });
    }
    let (_, at) = parse_quick_add(text, now, tz);
    at.map(|at| ReminderWhen::At { at })
}

fn parse_minutes(s: &str) -> Option<u32> {
    let s: String = s.split_whitespace().collect();
    let digits = s.chars().take_while(char::is_ascii_digit).count();
    let n: u32 = s[..digits].parse().ok()?;
    let per = match s[digits..].trim_end_matches('s') {
        "m" | "min" | "minute" | "mins" => 1,
        "h" | "hr" | "hour" => 60,
        "d" | "day" => 24 * 60,
        "w" | "week" => 7 * 24 * 60,
        _ => return None,
    };
    n.checked_mul(per)
}

/// "1h before", "30m before" or a due label, for a reminder line.
pub fn reminder_label(t: &Todo, r: &Reminder, now: Timestamp, tz: FixedOffset) -> String {
    let base = match &r.when {
        ReminderWhen::BeforeDue { minutes } => match *minutes {
            m if m % (24 * 60) == 0 => format!("{}d before", m / (24 * 60)),
            m if m % 60 == 0 => format!("{}h before", m / 60),
            m => format!("{m}m before"),
        },
        ReminderWhen::At { at } => due_label(*at, now, tz),
    };
    let state = if r.fired_at.is_some() {
        " · fired"
    } else if r.snoozed_until.is_some() {
        " · snoozed"
    } else if reminder_due_at(t, r).is_none() {
        " · needs a due date"
    } else {
        ""
    };
    format!("{base}{state}")
}

/// Reads what the user typed or pasted as a link: an id (`row_…`, `task_…`, `todo_…`),
/// a GitHub pull request or GitLab merge request URL, or any other http(s) URL.
pub fn parse_link(text: &str) -> Option<EntityRef> {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    if t.starts_with("row_") {
        return Some(EntityRef::Row(RowId::from(t)));
    }
    if t.starts_with("task_") {
        return Some(EntityRef::Task(TaskId::from(t)));
    }
    if t.starts_with("todo_") {
        return Some(EntityRef::Todo(TodoId::from(t)));
    }
    let rest = t
        .strip_prefix("https://")
        .or_else(|| t.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    // github: owner/repo/pull/N
    if let [owner, repo, "pull", n, ..] = parts.as_slice()
        && let Ok(number) = n.parse()
    {
        return Some(EntityRef::Pr(PrRef {
            provider: format!("github:{host}").into(),
            repo: format!("{owner}/{repo}"),
            number,
        }));
    }
    // gitlab: group/.../project/-/merge_requests/N
    if let Some(dash) = parts.iter().position(|p| *p == "-")
        && parts.get(dash + 1) == Some(&"merge_requests")
        && let Some(Ok(number)) = parts.get(dash + 2).map(|n| n.parse())
        && dash > 0
    {
        return Some(EntityRef::Pr(PrRef {
            provider: format!("gitlab:{host}").into(),
            repo: parts[..dash].join("/"),
            number,
        }));
    }
    Some(EntityRef::Url(t.to_string()))
}

/// Short chip text for a link. `refs` has the `R11` or `T42` of the rows and tasks looked up.
pub fn link_label(r: &EntityRef, refs: &HashMap<EntityRef, String>) -> String {
    if let Some(short) = refs.get(r) {
        return short.clone();
    }
    match r {
        EntityRef::Row(_) => "row".into(),
        EntityRef::Task(_) => "task".into(),
        EntityRef::Todo(_) => "todo".into(),
        EntityRef::Pr(pr) => {
            let repo = pr.repo.rsplit('/').next().unwrap_or(&pr.repo);
            format!("{repo}#{}", pr.number)
        }
        EntityRef::WorkItem(wi) => format!("AB#{}", wi.id),
        EntityRef::Url(u) => {
            let host = u.split("://").nth(1).unwrap_or(u);
            let host = host.split('/').next().unwrap_or(host);
            host.trim_start_matches("www.").to_string()
        }
    }
}

/// The new `order` values that put `id` at `to` in its section, only for those that change.
/// `None` when the due dates, which come first, would not let it be there.
pub fn place(items: &[&TodoView], id: &TodoId, to: usize) -> Option<Vec<(TodoId, i64)>> {
    let from = items.iter().position(|t| &t.todo.id == id)?;
    items.get(to)?;
    let mut orders: Vec<i64> = items.iter().map(|t| t.todo.order).collect();
    orders.sort_unstable();
    // Two with the same order would not have a place of their own.
    for i in 1..orders.len() {
        orders[i] = orders[i].max(orders[i - 1] + 1);
    }
    let mut new = items.to_vec();
    let moved = new.remove(from);
    new.insert(to, moved);
    if !new.is_sorted_by_key(|t| t.todo.due_at) {
        return None;
    }
    let all = new.iter().zip(orders);
    let changed = all.filter(|(t, o)| t.todo.order != *o);
    Some(changed.map(|(t, o)| (t.todo.id.clone(), o)).collect())
}

/// Right-click Copy on a todo: its title, notes and links, each only when it has them.
pub fn copy_items(t: &Todo) -> Vec<(&'static str, String)> {
    let mut out = vec![("Copy title", t.title.clone())];
    if !t.body_md.trim().is_empty() {
        out.push(("Copy notes", t.body_md.clone()));
    }
    if !t.links.is_empty() {
        let links: Vec<String> = t.links.iter().map(EntityRef::key).collect();
        out.push(("Copy links", links.join("\n")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    /// Wednesday 2026-12-16 10:00 UTC.
    fn now() -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap()
    }

    fn at(d: u32, h: u32, m: u32) -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap()
    }

    fn tv(id: &str, title: &str, due: Option<Timestamp>, done: bool, order: i64) -> TodoView {
        TodoView {
            todo: Todo {
                id: TodoId::from(id),
                title: title.into(),
                body_md: String::new(),
                due_at: due,
                done_at: done.then(now),
                links: vec![],
                order,
                created_at: now(),
                updated_at: now(),
            },
            reminders: vec![],
        }
    }

    #[test]
    fn a_todo_copies_its_title_and_only_the_notes_and_links_it_has() {
        let mut t = tv("todo_a", "Send KPIs", None, false, 1).todo;
        assert_eq!(copy_items(&t), [("Copy title", "Send KPIs".to_owned())]);
        t.body_md = "Ask Sam".into();
        t.links = vec![
            EntityRef::Url("https://a.dev".into()),
            EntityRef::Row(RowId::from("row_1")),
        ];
        let got = copy_items(&t);
        assert_eq!(got[1], ("Copy notes", "Ask Sam".to_owned()));
        assert_eq!(got[2], ("Copy links", "https://a.dev\nrow_1".to_owned()));
    }

    fn sample() -> Vec<TodoView> {
        vec![
            tv("todo_a", "Send KPIs", Some(at(16, 14, 0)), false, 1),
            tv("todo_b", "Renew cert", Some(at(15, 9, 0)), false, 2),
            tv("todo_c", "Book flights", None, false, 3),
            tv("todo_d", "Reply to Sam", None, true, 4),
            tv("todo_e", "Plan offsite", Some(at(20, 9, 0)), false, 5),
            tv("todo_f", "Lunch", Some(at(16, 12, 0)), false, 6),
            tv("todo_g", "Old idea", None, false, 0),
        ]
    }

    fn ids<'a>(g: &Group<'a>) -> Vec<&'a str> {
        g.items.iter().map(|t| t.todo.id.as_str()).collect()
    }

    #[test]
    fn groups_in_section_order_and_sorts_inside() {
        let todos = sample();
        let groups = group(&todos, "", now(), utc());
        let sections: Vec<TodoSection> = groups.iter().map(|g| g.section).collect();
        assert_eq!(sections, SECTIONS);
        assert_eq!(ids(&groups[0]), ["todo_b"]);
        assert_eq!(ids(&groups[1]), ["todo_f", "todo_a"]);
        assert_eq!(ids(&groups[2]), ["todo_e"]);
        assert_eq!(ids(&groups[3]), ["todo_g", "todo_c"]);
        assert_eq!(ids(&groups[4]), ["todo_d"]);
    }

    #[test]
    fn filter_drops_empty_sections() {
        let todos = sample();
        let groups = group(&todos, "  KPI ", now(), utc());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].section, TodoSection::Today);
        assert!(group(&todos, "nothing like this", now(), utc()).is_empty());
    }

    #[test]
    fn filter_matches_body_and_links() {
        let mut t = tv("todo_x", "x", None, false, 0);
        t.todo.body_md = "see the Door schedule".into();
        t.todo.links = vec![EntityRef::Url("https://example.com/spec".into())];
        assert!(matches(&t, "door"));
        assert!(matches(&t, "example.com"));
        assert!(!matches(&t, "window"));
    }

    #[test]
    fn navigation_skips_collapsed_done() {
        let todos = sample();
        let groups = group(&todos, "", now(), utc());
        let closed = nav_order(&groups, false);
        assert_eq!(closed.len(), 6);
        assert!(!closed.iter().any(|i| i.as_str() == "todo_d"));
        assert_eq!(nav_order(&groups, true).len(), 7);

        let first = step(&closed, None, 1);
        assert_eq!(first.as_ref().map(|i| i.as_str()), Some("todo_b"));
        let up = step(&closed, first.as_ref(), -1);
        assert_eq!(up, first, "clamps at the top");
        let last = step(&closed, Some(&TodoId::from("todo_c")), 5);
        assert_eq!(last.as_ref().map(|i| i.as_str()), Some("todo_c"));
        assert_eq!(step(&[], None, 1), None);
    }

    #[test]
    fn badge_counts_overdue_and_today() {
        let todos: Vec<Todo> = sample().into_iter().map(|t| t.todo).collect();
        assert_eq!(badge_count(&todos, now(), utc()), 3);
    }

    #[test]
    fn due_soon_window() {
        let t = |due| tv("t", "t", Some(due), false, 0).todo;
        assert!(is_due_soon(&t(at(16, 11, 59)), now()));
        assert!(!is_due_soon(&t(at(16, 12, 1)), now()));
        assert!(
            !is_due_soon(&t(at(16, 9, 0)), now()),
            "overdue is not due soon"
        );
    }

    #[test]
    fn due_labels() {
        let l = |d| due_label(d, now(), utc());
        assert_eq!(l(at(16, 15, 0)), "15:00");
        assert_eq!(l(at(17, 9, 0)), "Tomorrow 09:00");
        assert_eq!(l(at(15, 9, 0)), "Yesterday 09:00");
        assert_eq!(l(at(18, 15, 0)), "Fri 15:00");
        assert_eq!(l(at(28, 9, 0)), "28 Dec");
        assert_eq!(
            l(Utc.with_ymd_and_hms(2027, 2, 3, 9, 0, 0).unwrap()),
            "3 Feb 2027"
        );
    }

    #[test]
    fn reminder_input() {
        let p = |s| parse_reminder(s, now(), utc());
        assert_eq!(
            p("30m before"),
            Some(ReminderWhen::BeforeDue { minutes: 30 })
        );
        assert_eq!(
            p("1 hour before"),
            Some(ReminderWhen::BeforeDue { minutes: 60 })
        );
        assert_eq!(
            p("2 hours before due"),
            Some(ReminderWhen::BeforeDue { minutes: 120 })
        );
        assert_eq!(
            p("1d before"),
            Some(ReminderWhen::BeforeDue { minutes: 1440 })
        );
        assert_eq!(p("fri 3pm"), Some(ReminderWhen::At { at: at(18, 15, 0) }));
        assert_eq!(
            p("in 2 hours"),
            Some(ReminderWhen::At { at: at(16, 12, 0) })
        );
        assert_eq!(p("soon before"), None);
        assert_eq!(p("whenever"), None);
    }

    #[test]
    fn reminder_labels() {
        let todo = tv("todo_a", "t", Some(at(16, 14, 0)), false, 0).todo;
        let mut r = Reminder {
            id: "rem_1".into(),
            todo_id: todo.id.clone(),
            when: ReminderWhen::BeforeDue { minutes: 90 },
            fired_at: None,
            snoozed_until: None,
        };
        assert_eq!(reminder_label(&todo, &r, now(), utc()), "90m before");
        r.when = ReminderWhen::BeforeDue { minutes: 120 };
        assert_eq!(reminder_label(&todo, &r, now(), utc()), "2h before");
        r.fired_at = Some(now());
        assert_eq!(reminder_label(&todo, &r, now(), utc()), "2h before · fired");
        let mut undated = todo.clone();
        undated.due_at = None;
        r.fired_at = None;
        assert_eq!(
            reminder_label(&undated, &r, now(), utc()),
            "2h before · needs a due date"
        );
    }

    #[test]
    fn links_from_text() {
        assert_eq!(
            parse_link("https://github.com/example/doors/pull/57/files?x=1"),
            Some(EntityRef::Pr(PrRef {
                provider: "github:github.com".into(),
                repo: "example/doors".into(),
                number: 57,
            }))
        );
        assert_eq!(
            parse_link("https://gitlab.example.com/a/b/c/-/merge_requests/9"),
            Some(EntityRef::Pr(PrRef {
                provider: "gitlab:gitlab.example.com".into(),
                repo: "a/b/c".into(),
                number: 9,
            }))
        );
        assert_eq!(
            parse_link("row_personal"),
            Some(EntityRef::Row(RowId::from("row_personal")))
        );
        assert_eq!(
            parse_link(" https://example.com/doc "),
            Some(EntityRef::Url("https://example.com/doc".into()))
        );
        assert_eq!(parse_link("not a link"), None);
        assert_eq!(parse_link("ftp://x"), None);
    }

    #[test]
    fn link_labels() {
        let row = parse_link("row_personal").unwrap();
        let refs = HashMap::from([(row.clone(), "R5".to_owned())]);
        assert_eq!(link_label(&row, &refs), "R5");
        assert_eq!(link_label(&row, &HashMap::new()), "row", "never a raw id");
        assert_eq!(
            link_label(
                &parse_link("https://github.com/o/doors/pull/57").unwrap(),
                &refs
            ),
            "doors#57"
        );
        assert_eq!(
            link_label(&EntityRef::Url("https://www.example.com/a".into()), &refs),
            "example.com"
        );
    }

    #[test]
    fn a_todo_is_placed_among_those_with_its_due_date() {
        let id = TodoId::from;
        let ids = |v: Vec<(TodoId, i64)>| -> Vec<(String, i64)> {
            v.into_iter().map(|(i, o)| (i.0, o)).collect()
        };
        let [a, b, c] = [("a", 1), ("b", 5), ("c", 5)].map(|(n, o)| tv(n, n, None, false, o));
        let items = [&a, &b, &c];
        let to_end = ids(place(&items, &id("a"), 2).unwrap());
        assert_eq!(to_end, [("b".into(), 1), ("a".into(), 6)]);
        let up = ids(place(&items, &id("c"), 1).unwrap());
        assert_eq!(up, [("b".into(), 6)], "c keeps 5, so b goes after it");
        assert!(place(&items, &id("c"), 3).is_none(), "past the end");
        let mut later = c.clone();
        later.todo.due_at = Some(now());
        assert!(
            place(&[&a, &later], &id("a"), 1).is_none(),
            "the date decides"
        );
    }
}
