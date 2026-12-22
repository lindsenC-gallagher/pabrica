use pabrica_core::fixtures::FakeState;

use super::*;

#[test]
fn active_agents_put_waiting_on_you_first() {
    let state = FakeState::sample();
    let board = state.board(&BoardFilter::default());
    let active = active_agents(&board);
    let first_running = active
        .iter()
        .position(|a| a.state != SessionState::WaitingHuman)
        .unwrap_or(active.len());
    assert!(
        active[first_running..]
            .iter()
            .all(|a| a.state != SessionState::WaitingHuman)
    );
}

#[test]
fn the_session_state_picks_the_look() {
    assert_eq!(look(None), Look::Asleep);
    assert_eq!(look(Some(SessionState::Idle)), Look::Asleep);
    assert_eq!(look(Some(SessionState::Running)), Look::Busy);
    assert_eq!(look(Some(SessionState::WaitingHuman)), Look::Blocked);
}

#[test]
fn a_container_started_by_compose_still_names_its_clone() {
    let f = |l: &str| super::container_folder(l);
    assert_eq!(
        f(r"c:\Dev\ws\1|c:\Dev\ws\1\.devcontainer").as_deref(),
        Some(r"c:\Dev\ws\1")
    );
    assert_eq!(
        f(r"|C:\Dev\ws\2\.devcontainer").as_deref(),
        Some(r"C:\Dev\ws\2")
    );
    assert_eq!(f(r"|C:\Dev\other"), None, "not a dev container");
    assert_eq!(f("|"), None);
}

#[test]
fn only_dev_container_repos_give_container_agents() {
    let cfg = serde_json::json!({ "repos": [
        { "id": "cc-workspaces", "devcontainer": true, "pool": ["C:\\Dev\\cc-workspaces\\1"] },
        { "id": "gss", "pool": ["C:\\Dev\\gss\\2"] },
    ]});
    let names = container_agents(&cfg);
    assert!(names.contains_key("ccw-1"));
    assert!(!names.contains_key("gss-2"));
}

#[test]
fn the_idle_zzz_fits_in_the_room_above_the_list() {
    // The icon sits 1px down in its line; anything above that comes out of the list's top room.
    let top = ZZZ.iter().map(|z| z.1).fold(f32::MAX, f32::min);
    assert!(top + 1.0 >= -AGENTS_TOP_ROOM, "top z at {top}");
}

#[test]
fn the_working_ring_is_thin_and_shares_the_icon_centre() {
    assert_eq!(ring_offset() + RING / 2.0, ICON_BOX / 2.0);
    let svg = std::str::from_utf8(THIN_RING).unwrap();
    assert!(svg.starts_with("<svg") && svg.contains("stroke-width=\"1.2\""));
}

#[test]
fn every_agent_gets_a_line_and_idle_ones_have_no_task() {
    let agent = |name: &str| pabrica_core::Agent {
        id: pabrica_core::AgentId::from(name),
        name: name.into(),
        role: pabrica_core::AgentRole::Dynamic,
        model: pabrica_core::ModelPolicy::Dynamic,
        enabled: true,
        skills: Default::default(),
    };
    let roster = [agent("ccw-1"), agent("ccw-2")];
    let busy = |who: &str| ActiveAgent {
        task_id: TaskId::from("task_1"),
        agent: who.into(),
        task: "Review".into(),
        state: SessionState::Running,
    };
    let active = [busy("ccw-2"), busy("Claude app")];
    let lines = agent_lines(&roster, &active);
    let names: Vec<_> = lines.iter().map(|(n, a)| (*n, a.is_some())).collect();
    assert_eq!(
        names,
        [("ccw-1", false), ("ccw-2", true), ("Claude app", true)]
    );
}

#[test]
fn unread_is_counted_per_group_and_skips_resolved() {
    use pabrica_core::NotificationKind as K;
    let note = |kind: K, resolved: bool| {
        let mut n = FakeState::sample().notifications[0].clone();
        n.kind = kind;
        n.resolved_at = resolved.then(chrono::Utc::now);
        n
    };
    let counts = unread_by_group(&[
        note(K::Mention, false),
        note(K::ClaudeAnswered, false),
        note(K::AgentQuestion, false),
        note(K::MergeReady, true),
    ]);
    assert_eq!(counts.get(&NotifyGroup::Mentions), Some(&2));
    assert_eq!(counts.get(&NotifyGroup::WaitingOnMe), Some(&1));
    assert_eq!(counts.get(&NotifyGroup::Prs), None);
}

#[test]
fn hover_lists_six_unread_titles_then_a_count() {
    let titles: Vec<String> = (1..=8).map(|i| format!("n{i}")).collect();
    let text = hover_list("Mentions", Some(&titles));
    assert!(text.starts_with("Mentions\n• n1"));
    assert!(text.ends_with("• n6\nand 2 more"));
    assert_eq!(hover_list("PRs", None), "PRs\nNothing unread");
}

#[test]
fn token_switches_patch_manual_kinds() {
    let off = manual_kinds_patch(&BTreeSet::new(), TaskKind::CodeReview, false);
    assert_eq!(
        off,
        serde_json::json!({ "orchestrator": { "manual_kinds": ["code_review"] } })
    );
    let current: BTreeSet<_> = [TaskKind::CodeReview].into();
    let on = manual_kinds_patch(&current, TaskKind::CodeReview, true);
    assert_eq!(
        on,
        serde_json::json!({ "orchestrator": { "manual_kinds": [] } })
    );
}

#[test]
fn the_agents_menu_ticks_follow_the_state_it_reads() {
    let mut manual = BTreeSet::new();
    let ticks = token_ticks(&manual, true);
    assert_eq!(ticks.len(), TOKEN_KINDS.len() + 1);
    assert_eq!(ticks[0], (None, "Agents pick up work on their own", false));
    assert!(ticks[1..].iter().all(|t| t.2));
    // Ticking off one kind changes only its own box, as the open menu redraws.
    set_manual(&mut manual, TaskKind::FixCi, false);
    let ticks = token_ticks(&manual, false);
    assert!(ticks[0].2);
    let off: Vec<_> = ticks.iter().filter(|t| !t.2).map(|t| t.0).collect();
    assert_eq!(off, [Some(TaskKind::FixCi)]);
}

#[test]
fn j_and_k_walk_into_a_submenu_and_back_out() {
    assert_eq!(sub_step(None, 3, true), Some(0), "j enters the submenu");
    assert_eq!(sub_step(Some(1), 3, true), Some(2));
    assert_eq!(sub_step(Some(2), 3, true), None, "j off the end leaves it");
    assert_eq!(
        sub_step(Some(0), 3, false),
        None,
        "k off the top is the line"
    );
    assert_eq!(sub_step(None, 0, true), None, "no submenu: the next line");
}

#[test]
fn the_board_submenu_lists_all_then_every_row_kind() {
    let entries = kind_entries();
    assert_eq!(entries[0], (None, "All".to_owned()));
    assert_eq!(entries.len(), RowKind::ALL.len() + 1);
    let names: Vec<_> = entries.iter().map(|e| e.1.as_str()).collect();
    for want in [
        "Features",
        "Bugs",
        "PR reviews",
        "Work items",
        "Personal",
        "Prompts",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
}

#[test]
fn folding_a_section_saves_the_set_and_reads_back() {
    let mut folded = BTreeSet::new();
    let patch = fold_patch(&mut folded, Fold::Agents);
    assert_eq!(
        patch,
        serde_json::json!({ "ui": { "sidebar": { "collapsed_sections": ["agents"] } } })
    );
    fold_patch(&mut folded, Fold::Pinned);
    let config = serde_json::json!({ "ui": { "sidebar": {
        "collapsed_sections": ["pinned", "agents", "nonsense"]
    } } });
    assert_eq!(folded_sections(&config), folded);
    // A second click unfolds.
    let patch = fold_patch(&mut folded, Fold::Agents);
    assert_eq!(
        patch["ui"]["sidebar"]["collapsed_sections"],
        serde_json::json!(["pinned"])
    );
    assert!(folded_sections(&serde_json::json!({})).is_empty());
}

#[test]
fn every_page_has_a_route_and_keys() {
    for p in Page::ALL {
        assert!(
            ActiveKeys::default()
                .label(page_action(p).as_ref())
                .is_some()
        );
        let r = page_route(p);
        assert!(!matches!(r, Route::Entity(_)));
    }
}

#[test]
fn prs_sits_right_below_board() {
    assert_eq!(Page::ALL[..2], [Page::Board, Page::Prs]);
    assert_eq!(page_route(Page::Prs), Route::Prs);
    assert_eq!(
        ActiveKeys::default()
            .label(page_action(Page::Prs).as_ref())
            .as_deref(),
        Some("Alt+G")
    );
    // Switched off, it leaves the sidebar like the other optional pages.
    let off = pages_off(&serde_json::json!({ "features": { "prs": false } }));
    assert_eq!(off, [Page::Prs]);
}
