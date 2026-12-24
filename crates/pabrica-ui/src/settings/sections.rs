//! What each settings section draws. Every control reads the config and writes one key.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_base::SelectableText;
use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, Textarea};
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Icon, IconName, Sizable, h_flex, v_flex};
use pabrica_config::{Isolation, ThemeChoice};
use pabrica_core::{Appearance, HealthState, NotificationKind, NotifyGroup, Page};
use serde_json::{Value, json};

use super::form::{self, FieldKind, Provider, Section};
use super::{SettingsPage, TestResult, health_of};
use crate::keymap::{SHORTCUTS, display_keys};

pub(super) fn banner(text: String, color: Hsla) -> impl IntoElement + use<> {
    div()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(color)
        .text_sm()
        .child(text)
}

fn id(prefix: &str, path: &str) -> SharedString {
    SharedString::from(format!("{prefix}-{path}"))
}

/// The serde name of an enum value, from `serde_json::to_value(v)`.
fn enum_text(v: serde_json::Result<Value>) -> String {
    match v {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

impl SettingsPage {
    pub(super) fn render_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.section {
            Section::General => self.general(cx).into_any_element(),
            Section::Agents => self.agents(window, cx).into_any_element(),
            Section::Pipeline => self.pipeline(window, cx).into_any_element(),
            Section::Verification => self.verification(window, cx).into_any_element(),
            Section::Usage => self.usage_section(cx).into_any_element(),
            Section::Repositories => self.repos(window, cx).into_any_element(),
            Section::Notifications => self.notifications(window, cx).into_any_element(),
            Section::Github => self
                .accounts(Provider::Github, window, cx)
                .into_any_element(),
            Section::Ado => self.accounts(Provider::Ado, window, cx).into_any_element(),
            Section::Gitlab => self
                .accounts(Provider::Gitlab, window, cx)
                .into_any_element(),
            Section::Pagerduty => self.pagerduty(window, cx).into_any_element(),
            Section::Devops => self.devops(window, cx).into_any_element(),
            Section::Network => self.network(window, cx).into_any_element(),
            Section::Microphone => self.microphone(cx).into_any_element(),
            Section::Appearance => self.appearance(window, cx).into_any_element(),
            Section::Pinned => self.pins(window, cx).into_any_element(),
            Section::WebKeys => self.web_keys(window, cx).into_any_element(),
            Section::Keyboard => self.keyboard(window, cx).into_any_element(),
            Section::Data => self.data(window, cx).into_any_element(),
            Section::About => about(cx).into_any_element(),
        }
    }

    /// A labelled row: title and help on the left, the control on the right, the error below.
    pub(super) fn row(
        &self,
        path: &str,
        title: &str,
        help: &str,
        control: impl IntoElement,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme();
        // min_w_0 lets long help wrap instead of pushing the control off the page.
        let mut left = v_flex()
            .id(SharedString::from(format!("{path}-text")))
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(div().text_sm().child(SelectableText::new(
                format!("{path}-title"),
                title.to_owned(),
            )));
        if !help.is_empty() {
            left = left.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(SelectableText::new(format!("{path}-help"), help.to_owned())),
            );
        }
        let copies = copy_items(path, title, help, pabrica_config::lookup(&self.value, path));

        let mut col = v_flex().gap_1().py_2().child(
            h_flex()
                .gap_4()
                .items_center()
                .child(left)
                .child(div().flex_none().child(control)),
        );
        if let Some(e) = self.errors.get(path) {
            col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        // On the whole row, which has the focus, so its menu opens by key too.
        let row = self.revealing(path, col, cx);
        let row = row.id(SharedString::from(format!("{path}-row")));
        gpui::div().child(row.context_menu(move |menu, _, _| crate::copy::menu(menu, &copies)))
    }

    pub(super) fn text(
        &mut self,
        path: &str,
        kind: FieldKind,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let state = self.field(path, kind, window, cx);
        div().w(px(width)).child(Input::new(&state).small())
    }

    pub(super) fn text_row(
        &mut self,
        path: &str,
        title: &str,
        help: &str,
        kind: FieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        if form::is_long_text(path) {
            return self.area_row(path, title, help, kind, window, cx);
        }
        let width = match kind {
            FieldKind::Count { .. } | FieldKind::Fraction => 90.0,
            FieldKind::Url | FieldKind::Optional | FieldKind::List => 360.0,
            _ => 220.0,
        };
        let input = self.text(path, kind, width, window, cx);
        self.row(path, title, help, input, cx)
    }

    /// A multi-line box that grows with its text, under the title and help, full width.
    pub(super) fn area(
        &mut self,
        path: &str,
        kind: FieldKind,
        min_rows: usize,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let state = self.area_state(path, kind, min_rows, placeholder, window, cx);
        div().w_full().child(Textarea::new(&state))
    }

    fn area_row(
        &mut self,
        path: &str,
        title: &str,
        help: &str,
        kind: FieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme().clone();
        let help = format!("{help} Ctrl+Enter saves.").trim().to_owned();
        let mut col = v_flex()
            .gap_1()
            .py_2()
            .child(div().text_sm().child(title.to_owned()))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(help),
            )
            .child(self.area(path, kind, 3, "", window, cx));
        if let Some(e) = self.errors.get(path) {
            col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        self.revealing(path, col, cx)
    }

    fn switch(&self, path: &str, cx: &mut Context<Self>) -> Switch {
        let on = form_bool(&self.value, path);
        let key = path.to_owned();
        Switch::new(id("switch", path))
            .checked(on)
            .on_click(cx.listener(move |p, on: &bool, _, cx| p.set(&key, Value::Bool(*on), cx)))
    }

    fn switch_row(&self, path: &str, title: &str, help: &str, cx: &mut Context<Self>) -> gpui::Div {
        let s = self.switch(path, cx);
        self.row(path, title, help, s, cx)
    }

    /// A button showing the current value that opens a menu of `choices`.
    /// Unset, on or off, so a choice can be taken back.
    fn editor_vim_choice(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let chosen = self.config.ui.editor.vim;
        let label = |v: Option<bool>| match v {
            None => "Same as keyboard style",
            Some(true) => "On",
            Some(false) => "Off",
        };
        Button::new(id("choice", "ui.editor.vim"))
            .label(label(chosen))
            .outline()
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for v in [None, Some(true), Some(false)] {
                    let this = this.clone();
                    menu = menu.item(PopupMenuItem::new(label(v)).checked(v == chosen).on_click(
                        move |_, _, cx| {
                            let _ = this.update(cx, |p, cx| p.set("ui.editor.vim", json!(v), cx));
                        },
                    ));
                }
                menu
            })
    }

    pub(super) fn choice(
        &self,
        path: &str,
        current: String,
        choices: &[&'static str],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let key = path.to_owned();
        let choices = choices.to_vec();
        let shown = current.clone();
        Button::new(id("choice", path))
            .label(current)
            .outline()
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for c in &choices {
                    let (this, key, c) = (this.clone(), key.clone(), *c);
                    menu = menu.item(PopupMenuItem::new(c).checked(shown == c).on_click(
                        move |_, _, cx| {
                            // `default` removes the override.
                            let v = if c == "default" {
                                Value::Null
                            } else {
                                json!(c)
                            };
                            let _ = this.update(cx, |p, cx| p.set(&key, v, cx));
                        },
                    ));
                }
                menu
            })
    }

    pub(super) fn section_title(&self, text: &str, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .pt_4()
            .pb_1()
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .relative()
            .child(text.to_owned())
            .child(self.heading_mark())
    }

    fn microphone(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let model = self.choice(
            "voice.model",
            enum_text(serde_json::to_value(self.config.voice.model)),
            &["tiny.en", "base.en", "small.en"],
            cx,
        );
        v_flex()
            .child(self.switch_row(
                "voice.enabled",
                "Hold Space to talk",
                "Hold Space (in vim style, a moment longer than a leader press) and speak; let go to ask Claude in a new chat. The words stay on this PC.",
                cx,
            ))
            .child(self.row(
                "voice.model",
                "Speech model",
                "tiny.en (78 MB) is fastest, base.en (148 MB) is the default, small.en (488 MB) is most accurate. Downloads once into the data folder.",
                model,
                cx,
            ))
            .child(self.switch_row(
                "voice.speak_answers",
                "Read answers aloud",
                "Says the first sentence of the answer to a spoken question. The full answer shows in the chat.",
                cx,
            ))
            .children(crate::voice::settings_panel(cx))
    }

    fn general(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let login = self.autostart.unwrap_or(self.config.app.launch_at_login);
        let autostart = Switch::new("switch-launch-at-login")
            .checked(login)
            .on_click(cx.listener(|p, on: &bool, _, cx| p.set_autostart(*on, cx)));
        let pages: Vec<&'static str> = Page::ALL.iter().map(|p| page_slug(*p)).collect();
        let default_page = self.choice(
            "app.default_page",
            enum_text(serde_json::to_value(self.config.app.default_page)),
            &pages,
            cx,
        );
        v_flex()
            .child(self.row(
                "app.launch_at_login",
                "Launch at login",
                "Start pabrica when you sign in.",
                autostart,
                cx,
            ))
            .child(self.switch_row(
                "app.start_minimised",
                "Start minimised",
                "When launched at login, start in the tray.",
                cx,
            ))
            .child(self.switch_row(
                "orchestrator.auto_start",
                "Start the queue on launch",
                "Agents pick up ready work on their own.",
                cx,
            ))
            .child(self.switch_row(
                "orchestrator.remove_folders",
                "Remove folders of closed rows",
                "Off: the folder of a finished row is kept, and you delete it yourself. On: pabrica deletes the worktree or clone it made for the row, also for rows that finished while this was off. A folder with work that is not pushed is kept.",
                cx,
            ))
            .child(self.switch_row(
                "features.devops",
                "DevOps page",
                "Kubernetes, logs, dashboards and PagerDuty. Off hides the page, its menu, keys and status lights.",
                cx,
            ))
            .child(self.switch_row(
                "features.rest",
                "REST page",
                "Send requests from .http collections, like Postman. Off hides the page and its keys, and refuses rest.send.",
                cx,
            ))
            .child(self.switch_row(
                "features.logs",
                "Logs page",
                "Read local log files and CloudWatch log groups. Off hides the page and its keys.",
                cx,
            ))
            .child(self.switch_row(
                "features.timesheet",
                "Timesheet page",
                "Fill in your OnePlan timesheet from your Outlook calendar. Off hides the page and its keys.",
                cx,
            ))
            .child(self.switch_row(
                "features.prs",
                "PRs page",
                "GitHub's PR inbox in a web view, below Board. Off hides the page and its keys.",
                cx,
            ))
            .child(self.switch_row(
                "features.runbooks",
                "Runbooks",
                "On DevOps, PagerDuty, an incident with a runbook gets an Open runbook button. A runbook is a Markdown file in the runbooks folder of your settings, with live charts, logs and pods. It only reads.",
                cx,
            ))
            .child(self.row(
                "app.default_page",
                "Default page",
                "The page shown at launch.",
                default_page,
                cx,
            ))
    }

    fn agents(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut col = v_flex()
            .child(self.text_row(
                "orchestrator.max_parallel_agents",
                "Agents",
                "General agents, Agent 1 to N (up to 10). Each takes any task, on the model set for that kind of task. Lowering it stops new sessions; running ones finish.",
                FieldKind::Count { min: 1 },
                window,
                cx,
            ))
            .child(self.text_row(
                "orchestrator.max_active_rows",
                "Max active rows",
                "Rows in flight at once. 0 means no cap.",
                FieldKind::Count { min: 0 },
                window,
                cx,
            ))
            .child(self.section_title("Sessions", cx))
            .child(self.text_row(
                "agents.chat_model",
                "Ask Claude model",
                "Any model alias, such as opus or fable.",
                FieldKind::Model,
                window,
                cx,
            ))
            .child(self.text_row(
                "agents.comments.github",
                "Comments on GitHub: skill or prompt",
                "How Ask Claude writes PR comments. /gh-pr-comment uses that skill from your Claude skills folder. Any other text is the prompt itself. Blank uses a short built-in one. A new chat picks up a change.",
                FieldKind::Plain,
                window,
                cx,
            ))
            .child(self.text_row(
                "agents.comments.tfs",
                "Comments on TFS: skill or prompt",
                "The same for work items, such as /ado-comment.",
                FieldKind::Plain,
                window,
                cx,
            ));
        let mode = self.choice(
            "agents.permission_mode",
            self.config.agents.permission_mode.clone(),
            &["default", "acceptEdits", "plan", "bypassPermissions"],
            cx,
        );
        col = col
            .child(self.row(
                "agents.permission_mode",
                "Permission mode",
                "How Claude Code asks before acting.",
                mode,
                cx,
            ))
            .child(self.text_row(
                "agents.context.compact_at",
                "Compact at",
                "Compact a session when it fills this share of its context window.",
                FieldKind::Fraction,
                window,
                cx,
            ))
            .child(self.text_row(
                "agents.context.fresh_at",
                "Start fresh at",
                "Hand off to a new session when it fills this share.",
                FieldKind::Fraction,
                window,
                cx,
            ))
            .child(self.text_row(
                "agents.claude_path",
                "claude executable",
                "Leave blank to find it on PATH.",
                FieldKind::Optional,
                window,
                cx,
            ))
            .child(self.text_row(
                "agents.allowed_tools",
                "Allowed tools",
                "Permission rules task sessions get on your own repos, comma separated, such as Bash(cargo test *). Each repo can add its own in the file.",
                FieldKind::List,
                window,
                cx,
            ))
            .child(self.text_row(
                "agents.devcontainer_idle_mins",
                "Stop idle dev containers after",
                "Minutes with no Claude Code in an agent's dev container, pabrica's or one you started, before pabrica stops it. A task its agent has not finished keeps it up. An open shell does not. Its next task starts it again. 0 never stops it.",
                FieldKind::Count { min: 0 },
                window,
                cx,
            ));
        col
    }

    fn repos(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut col = v_flex().gap_3().child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Local repos agents may work in. Enter or a click opens one."),
        );
        let repos = self.config.repos.clone();
        let mut list = v_flex();
        for (i, r) in repos.iter().enumerate() {
            let base = format!("repos.{i}");
            let isolation = self.choice(
                &format!("{base}.isolation"),
                enum_text(serde_json::to_value(r.isolation)),
                &[
                    iso(Isolation::Worktree),
                    iso(Isolation::Clone),
                    iso(Isolation::InPlace),
                ],
                cx,
            );
            let what = r.id.to_string();
            let open = self.open_repo == Some(i);
            let key = format!("repo-head-{i}");
            let handle = self.stop(&format!("{key}-stop"), true, cx);
            let head = h_flex()
                .id(SharedString::from(key.clone()))
                .track_focus(&handle)
                .map(|d| crate::theme::keyboard_cursor(d, handle.is_focused(window), true, cx))
                // Enter opens it, as a click does.
                .on_key_down(cx.listener(move |p, ev: &gpui::KeyDownEvent, _, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter") {
                        p.open_repo = if p.open_repo == Some(i) {
                            None
                        } else {
                            Some(i)
                        };
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .small(),
                )
                .child(what.clone())
                .on_click(cx.listener(move |p, _, _, cx| {
                    p.open_repo = if p.open_repo == Some(i) {
                        None
                    } else {
                        Some(i)
                    };
                    cx.notify();
                }));
            list = list.child(self.revealing(&key, div().child(head), cx));
            if !open {
                continue;
            }
            list = list.child(
                v_flex()
                    .gap_1()
                    .px_4()
                    .pb_3()
                    .child(self.text_row(
                        &format!("{base}.id"),
                        "Id",
                        "",
                        FieldKind::Text,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.path"),
                        "Path",
                        "The folder must exist.",
                        FieldKind::Text,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.default_branch"),
                        "Default branch",
                        "Blank means the repo's own.",
                        FieldKind::Optional,
                        window,
                        cx,
                    ))
                    .child(self.row(
                        &format!("{base}.isolation"),
                        "Isolation",
                        "worktree, clone or in_place.",
                        isolation,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.pool"),
                        "Clone pool",
                        "Full paths of existing clones that rows take turns in, comma separated. Overrides isolation. Each clone gets its own agent, named after it.",
                        FieldKind::List,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.init_prompt"),
                        "Clone set-up prompt",
                        "Claude Code runs this in a pool clone that has uncommitted changes before handing it to a row, such as: stash work in progress but keep local set-up. pabrica uses the clone only if it is clean afterwards.",
                        FieldKind::Optional,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.agent_prefix"),
                        "Agent name prefix",
                        "Clone agents are named prefix-clone, such as ccws-3. Blank uses a short form of the repo id.",
                        FieldKind::Optional,
                        window,
                        cx,
                    ))
                    .child(self.switch_row(
                        &format!("{base}.devcontainer"),
                        "Dev container",
                        "Agents, take-overs and shells run inside the clone's dev container. Needs Docker and the devcontainer CLI.",
                        cx,
                    ))
                    .child(
                        h_flex().child(
                            Button::new(SharedString::from(format!("remove-repo-{i}")))
                                .label("Remove repo")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.open_repo = None;
                                    p.confirm_remove("repos", i, what.clone(), window, cx)
                                })),
                        ),
                    ),
            );
        }
        col = col.child(card(cx).p_1().gap_0().child(list));
        if !repos.is_empty() {
            let first = format!("First in the list ({})", repos[0].id);
            let shown = self
                .config
                .app
                .default_repo
                .as_ref()
                .filter(|id| repos.iter().any(|r| &r.id == *id))
                .map_or(first.clone(), |id| id.to_string());
            let choices: Vec<(String, Value)> = std::iter::once((first, Value::Null))
                .chain(repos.iter().map(|r| (r.id.to_string(), json!(r.id.0))))
                .collect();
            let pick = self.kind_picker("app.default_repo".into(), shown, choices, cx);
            col = col.child(self.row(
                "app.default_repo",
                "Default repo",
                "The repo a new row starts with.",
                pick,
                cx,
            ));
        }
        if let Some(e) = self.errors.get("repos") {
            col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        let n = repos.len();
        let root = pabrica_config::default_scan_root();
        let note = self
            .scan_note
            .clone()
            .map(|t| div().text_xs().text_color(theme.muted_foreground).child(t));
        col.child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("add-repo")
                        .icon(IconName::Plus)
                        .label("Add repo")
                        .outline()
                        .small()
                        .on_click(cx.listener(move |p, _, _, cx| {
                            let here = std::env::current_dir().unwrap_or_default();
                            let item = json!({"id": format!("repo-{}", n + 1), "path": here, "isolation": "in_place"});
                            p.open_repo = Some(n);
                            p.add("repos", item, cx)
                        })),
                )
                .child(
                    Button::new("scan-repos")
                        .icon(IconName::Search)
                        .label(format!("Scan {}", root.display()))
                        .child(crate::keymap::key_hint("S"))
                        .tooltip("Add every git clone in this folder. Clones of one repo share an entry: main is its path, the rest its pool.")
                        .outline()
                        .small()
                        .on_click(cx.listener(move |p, _, _, cx| p.scan_repos(root.clone(), cx))),
                ),
        )
        .children(note)
    }

    fn accounts(
        &mut self,
        provider: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let ids = form::account_ids(&self.config, provider);
        let mut col = v_flex().gap_3();
        if ids.is_empty() {
            col = col.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No accounts yet. Add one, paste a token, then press Test."),
            );
        }
        for (i, acct) in ids.iter().enumerate() {
            let base = format!("{}.{i}", provider.list_path());
            let mut c = card(cx).child(self.account_header(acct, cx));
            match provider {
                Provider::Github => {
                    c = c
                        .child(self.text_row(
                            &format!("{base}.host"),
                            "Host",
                            "github.com, or your GitHub Enterprise host.",
                            FieldKind::Text,
                            window,
                            cx,
                        ))
                        .child(self.switch_row(
                            &format!("{base}.auto_track_review_requests"),
                            "Track review requests",
                            "PRs that ask for your review become rows.",
                            cx,
                        ))
                        .child(self.switch_row(
                            &format!("{base}.ignore_bot_comments"),
                            "Ignore bot comments",
                            "Bot review threads create no tasks.",
                            cx,
                        ))
                        .child(self.text_row(
                            &format!("{base}.test_check_pattern"),
                            "Test check pattern",
                            "A failed check matching this regex is a test failure.",
                            FieldKind::Text,
                            window,
                            cx,
                        ))
                        .child(self.text_row(
                            &format!("{base}.claude_bot"),
                            "Claude bot login",
                            "Its reply after an @claude comment marks the mention answered.",
                            FieldKind::Text,
                            window,
                            cx,
                        ));
                }
                Provider::Ado => {
                    c = c
                        .child(self.text_row(
                            &format!("{base}.base_url"),
                            "Collection URL",
                            "Such as https://tfs.example.com/tfs/DefaultCollection",
                            FieldKind::Url,
                            window,
                            cx,
                        ))
                        .child(self.text_row(
                            &format!("{base}.project"),
                            "Project",
                            "",
                            FieldKind::Text,
                            window,
                            cx,
                        ))
                        .child(self.text_row(
                            &format!("{base}.api_version"),
                            "API version",
                            "Older servers need 5.0.",
                            FieldKind::Text,
                            window,
                            cx,
                        ))
                        .child(self.text_row(
                            &format!("{base}.tls_ca_file"),
                            "CA file",
                            "A private certificate authority, if your server uses one.",
                            FieldKind::Optional,
                            window,
                            cx,
                        ));
                }
                Provider::Gitlab => {
                    c = c
                        .child(self.text_row(
                            &format!("{base}.base_url"),
                            "URL",
                            "Such as https://gitlab.com",
                            FieldKind::Url,
                            window,
                            cx,
                        ))
                        .child(self.text_row(
                            &format!("{base}.tls_ca_file"),
                            "CA file",
                            "A private certificate authority, if your server uses one.",
                            FieldKind::Optional,
                            window,
                            cx,
                        ))
                        .child(self.text_row(
                            &format!("{base}.claude_bot"),
                            "Claude bot username",
                            "Its reply after an @claude comment marks the mention answered.",
                            FieldKind::Text,
                            window,
                            cx,
                        ));
                }
            }
            c = c.child(self.token_row(provider, i, acct, window, cx));
            col = col.child(c);
        }
        if let Some(e) = self.errors.get(provider.list_path()) {
            col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        col.child(
            h_flex().child(
                Button::new(id("add-account", provider.list_path()))
                    .icon(IconName::Plus)
                    .label("Add account")
                    .outline()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| {
                        let item = provider.new_account(&form::account_ids(&p.config, provider));
                        p.add(provider.list_path(), item, cx)
                    })),
            ),
        )
    }

    fn account_header(&self, acct: &str, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (state, color) = match health_of(&self.health, acct) {
            Some(h) => {
                let when = h
                    .last_poll
                    .map(|t| format!(", last poll {}", clock(t, chrono::Utc::now())))
                    .unwrap_or_default();
                let who = h
                    .identity
                    .as_ref()
                    .map(|i| format!(" as {i}"))
                    .unwrap_or_default();
                match h.state {
                    HealthState::Connected => (format!("Connected{who}{when}"), theme.success),
                    HealthState::AuthFailed => ("Sign-in failed".to_owned(), theme.danger),
                    HealthState::RateLimited => (
                        format!(
                            "Rate limited{}",
                            h.rate
                                .as_ref()
                                .and_then(|r| r.paused_until.or(r.reset_at))
                                .map(|t| format!(" until {}", clock(t, chrono::Utc::now())))
                                .unwrap_or_default()
                        ),
                        theme.warning,
                    ),
                    HealthState::Unreachable => ("Unreachable".to_owned(), theme.warning),
                }
            }
            None => ("Not polled yet".to_owned(), theme.muted_foreground),
        };
        h_flex()
            .justify_between()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(acct.to_owned()),
            )
            .child(div().text_xs().text_color(color).child(state))
    }

    fn token_row(
        &mut self,
        provider: Provider,
        index: usize,
        acct: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let key = format!("token:{acct}");
        let set = self.secrets.get(acct).copied().unwrap_or(false);
        let state = self.field(&key, FieldKind::Optional, window, cx);
        let (save_id, remove_id) = (acct.to_owned(), acct.to_owned());
        let mut controls = h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .px_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(if set {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .text_xs()
                    .child(if set { "Set" } else { "Not set" }),
            )
            .child(
                div()
                    .w(px(220.0))
                    .child(Input::new(&state).small().mask_toggle()),
            )
            .child(
                Button::new(id("save-token", acct))
                    .label(if set { "Replace" } else { "Save" })
                    .primary()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| p.save_token(save_id.clone(), cx))),
            );
        if set {
            controls = controls.child(
                Button::new(id("remove-token", acct))
                    .label("Remove")
                    .outline()
                    .small()
                    .on_click(
                        cx.listener(move |p, _, _, cx| p.remove_token(remove_id.clone(), cx)),
                    ),
            );
        }
        controls = controls.child(
            Button::new(id("test", acct))
                .label("Test")
                .child(crate::keymap::key_hint("T"))
                .outline()
                .small()
                .on_click(cx.listener(move |p, _, _, cx| p.test_account(provider, index, cx))),
        );
        let mut col = v_flex()
            .gap_1()
            .py_2()
            .child(div().text_sm().child("Token"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Kept in the OS keystore. pabrica never shows it again."),
            );
        col = col.child(controls);
        if let Some(e) = self.errors.get(&key) {
            col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        match self.tests.get(acct) {
            Some(TestResult::Running) => col = col.child(div().text_xs().child("Testing...")),
            Some(TestResult::Ok(who)) => {
                col = col.child(div().text_xs().text_color(theme.success).child(who.clone()))
            }
            Some(TestResult::Failed(e)) => {
                col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()))
            }
            None => {}
        }
        let remove = Button::new(id("remove-account", acct))
            .label("Remove account")
            .danger()
            .small()
            .on_click(
                cx.listener(move |p, _, window, cx| p.remove_account(provider, index, window, cx)),
            );
        col.child(h_flex().pt_2().child(remove))
    }

    fn notifications(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut col = v_flex().child(self.text_row(
            "notifications.quiet_hours",
            "Quiet hours",
            "No toasts between these times, such as 22:00-07:00. The feed still fills. Blank turns them off.",
            FieldKind::QuietHours,
            window,
            cx,
        ));
        let day = self.choice(
            "timesheet.remind_day",
            enum_text(serde_json::to_value(self.config.timesheet.remind_day)),
            &["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
            cx,
        );
        col = col
            .child(self.section_title("Timesheet reminder", cx))
            .child(self.switch_row(
                "timesheet.remind",
                "Remind me to fill in the timesheet",
                "Once a week, with a button that opens the Timesheet page. If the PC was asleep or pabrica was closed, it comes when you are back, up to four days late.",
                cx,
            ))
            .child(self.row(
                "timesheet.remind_day",
                "Reminder day",
                "The day of the week it comes.",
                day,
                cx,
            ))
            .child(self.text_row(
                "timesheet.remind_at",
                "Reminder time",
                "Your local time, such as 16:00.",
                FieldKind::Time,
                window,
                cx,
            ));
        // Each event: off (never shown), silent (in the feed, already read), in the app, and an OS notification (when pabrica is not in front).
        for group in NotifyGroup::ALL {
            let head = h_flex()
                .child(div().flex_1().child(self.section_title(group.label(), cx)))
                .child(
                    h_flex()
                        .gap_4()
                        .pt_4()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(div().w(px(56.0)).child("Off"))
                        .child(div().w(px(56.0)).child("Silent"))
                        .child(div().w(px(56.0)).child("In-app"))
                        .child(div().w(px(56.0)).child("OS")),
                );
            col = col.child(head);
            for kind in NotificationKind::ALL
                .into_iter()
                .filter(|k| k.group() == group)
            {
                let path = form::channel_path(kind);
                let ch = form::channel_for(&self.value, kind);
                let tick = |id: &str, on: bool, which: u8, cx: &mut Context<Self>| {
                    let key = path.clone();
                    div().w(px(56.0)).child(
                        Checkbox::new(SharedString::from(format!("{id}-{path}")))
                            .checked(on)
                            // Off silences everything, so the rest has nothing to say.
                            .disabled(which != 0 && ch.off)
                            .on_click(cx.listener(move |p, on: &bool, _, cx| {
                                let mut ch = form::channel_for(&p.value, kind);
                                match which {
                                    0 => ch.off = *on,
                                    1 => ch.silent = *on,
                                    2 => ch.in_app = *on,
                                    _ => ch.os = *on,
                                }
                                p.set(&key, json!({ "in_app": ch.in_app, "os": ch.os, "off": ch.off, "silent": ch.silent }), cx);
                            })),
                    )
                };
                let control = h_flex()
                    .gap_4()
                    .child(tick("off", ch.off, 0, cx))
                    .child(tick("silent", ch.silent, 1, cx))
                    .child(tick("in-app", ch.in_app, 2, cx))
                    .child(tick("os", ch.os, 3, cx));
                col = col.child(self.row(&path, kind.label(), "", control, cx));
            }
        }
        col
    }

    fn appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let choice = self.config.app.theme.clone();
        let follow = matches!(choice, ThemeChoice::System { .. });
        let active = choice.name_for(Appearance::Dark).to_owned();
        let follow_switch = Switch::new("switch-follow-system")
            .checked(follow)
            .on_click(cx.listener(move |p, on: &bool, _, cx| {
                let v = match (&p.config.app.theme, *on) {
                    (ThemeChoice::Named(n), true) => json!({"light": "pabrica-light", "dark": n}),
                    (ThemeChoice::System { dark, .. }, false) => json!(dark),
                    _ => return,
                };
                p.set("app.theme", v, cx);
            }));
        let mut list = v_flex().gap_1();
        let themes = self.themes.clone();
        if themes.is_empty() {
            list = list.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No themes found."),
            );
        }
        for (i, t) in themes.iter().enumerate() {
            let name = t.name.clone();
            let shown = self.preview.as_deref() == Some(&name);
            let mark = if name == active {
                " (in use)"
            } else if shown {
                " (preview)"
            } else {
                ""
            };
            let mut row = h_flex()
                .gap_2()
                .items_center()
                .child(div().w(px(240.0)).text_sm().child(format!("{name}{mark}")))
                .child(
                    div()
                        .w(px(60.0))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(enum_text(serde_json::to_value(t.appearance))),
                );
            if let Some(e) = &t.error {
                row = row.child(div().text_xs().text_color(theme.danger).child(e.clone()));
            } else {
                let (pv, use_name) = (name.clone(), name.clone());
                row = row
                    .child(
                        Button::new(("preview-theme", i))
                            .label("Preview")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(move |p, _, _, cx| {
                                p.preview_theme(Some(pv.clone()), cx)
                            })),
                    )
                    .child(
                        Button::new(("use-theme", i))
                            .label("Use")
                            .outline()
                            .xsmall()
                            .on_click(
                                cx.listener(move |p, _, _, cx| p.use_theme(use_name.clone(), cx)),
                            ),
                    );
            }
            list = list.child(row);
        }
        let size = crate::zoom::size(cx);
        let zoom = |id: &'static str, label: &'static str, step: i8| {
            Button::new(id)
                .label(label)
                .outline()
                .small()
                .on_click(move |_, window, cx| crate::zoom::step(step, window, cx))
        };
        let font_size = h_flex()
            .gap_1()
            .items_center()
            .child(zoom("font-smaller", "A-", -1))
            .child(
                div()
                    .w(px(56.0))
                    .text_center()
                    .text_sm()
                    .child(format!("{size} px")),
            )
            .child(zoom("font-larger", "A+", 1))
            .child(zoom("font-reset", "Reset", 0));
        let code = |id: &'static str, label: &'static str, step: i8| {
            Button::new(id)
                .label(label)
                .outline()
                .small()
                .on_click(move |_, window, cx| crate::zoom::step_editor(step, window, cx))
        };
        let editor_size = h_flex()
            .gap_1()
            .items_center()
            .child(code("code-smaller", "A-", -1))
            .child(
                div()
                    .w(px(56.0))
                    .text_center()
                    .text_sm()
                    .child(format!("{} px", crate::zoom::editor_size(cx))),
            )
            .child(code("code-larger", "A+", 1))
            .child(code("code-reset", "Reset", 0));
        let mut col = v_flex()
            .child(self.row(
                "app.theme",
                "Follow system",
                "Use a light theme when the OS is light.",
                follow_switch,
                cx,
            ))
            .child(self.row(
                "appearance.font_size",
                "Text size",
                "12 to 24 px. Ctrl+= and Ctrl+- change it anywhere; Ctrl+Shift+0 resets it.",
                font_size,
                cx,
            ))
            .child(self.row(
                "ui.editor.zoom",
                "Text size in the editors",
                "8 to 32 px, for Files and REST. Ctrl+Alt+= and Ctrl+Alt+-, or Ctrl and the mouse wheel over an editor. Ctrl+Alt+0 resets it.",
                editor_size,
                cx,
            ))
            .child(self.text_row(
                "appearance.font_family",
                "Font",
                "An installed font, such as JetBrains Mono or Segoe UI. If it is not installed, the theme's font is used.",
                FieldKind::Text,
                window,
                cx,
            ))
            .child(self.switch_row(
                "ui.webview",
                "Open links in pabrica",
                "Web links open in pabrica's web view. Ctrl+click a link, or press Ctrl+O, to open it in your browser.",
                cx,
            ))
            .child(self.text_row(
                "ui.undo_secs",
                "Undo toast (seconds)",
                "How long the Undo toast stays after a delete. Hovering it pauses the count.",
                FieldKind::Count { min: 1 },
                window,
                cx,
            ))
            .child(self.section_title("Themes", cx))
            .child(list);
        if self.preview.is_some() {
            col = col.child(
                h_flex().pt_2().child(
                    Button::new("end-preview")
                        .label("End preview")
                        .child(crate::keymap::key_hint("Esc"))
                        .outline()
                        .small()
                        .on_click(cx.listener(|p, _, _, cx| p.preview_theme(None, cx))),
                ),
            );
        }
        let dir = self.paths.themes_dir();
        col.child(
            h_flex().pt_3().child(
                Button::new("open-themes")
                    .icon(IconName::FolderOpen)
                    .label("Open themes folder")
                    .outline()
                    .small()
                    .on_click(move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&dir);
                        cx.open_with_system(&dir);
                    }),
            ),
        )
    }

    fn keyboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let style = self.choice(
            "app.keymap_style",
            enum_text(serde_json::to_value(self.config.app.keymap_style)),
            &["default", "vim"],
            cx,
        );
        let mut col = v_flex()
            .gap_1()
            .child(self.row(
                "app.keymap_style",
                "Keyboard style",
                "Vim adds Ctrl+H/J/K/L to move between panes, Shift+H and Shift+L to switch tabs, \
                 Ctrl+F and Ctrl+B for forward and back (in a text pane they page it), and Space for a menu of commands. Ctrl+B no longer collapses the \
                 sidebar (Space E does) and Shift+H no longer holds a row (Space M H does).",
                style,
                cx,
            ))
            .child(
                self.row(
                    "ui.editor.vim",
                    "Vim keys in the code editors",
                    "Normal and insert mode in a row's Files tab and on the REST page. Esc goes back to normal mode. Until you pick On or Off it follows the keyboard style.",
                    self.editor_vim_choice(cx),
                    cx,
                ),
            )
            .child(
                div()
                    .pt_2()
                    .pb_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Type a shortcut such as ctrl-shift-k to override the default. Clear it to reset."),
            );
        let mut seen = Vec::new();
        for s in SHORTCUTS {
            let name = (s.action)().name().to_owned();
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let path = format!("keymap.{name}");
            let input = self.text(&path, FieldKind::Keystroke, 160.0, window, cx);
            let mut row = v_flex().child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .w(px(110.0))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(s.group),
                    )
                    .child(div().w(px(260.0)).text_sm().child(s.help))
                    .child(div().w(px(130.0)).text_sm().child(display_keys(s.keys)))
                    .child(input),
            );
            if let Some(e) = self.errors.get(&path) {
                row = row.child(div().text_xs().text_color(theme.danger).child(e.clone()));
            }
            col = col.child(self.revealing(&path, row, cx));
        }
        col
    }

    fn network(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex().child(self.text_row(
            "network.proxy",
            "Proxy",
            "One http:// or https:// proxy for GitHub, GitLab and Azure DevOps, \
             such as http://proxy.corp:8080. Leave blank to use HTTPS_PROXY, HTTP_PROXY \
             and NO_PROXY, then the system proxy. PAC files and WPAD are not read.",
            FieldKind::Optional,
            window,
            cx,
        ))
    }

    fn data(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let paths = self.paths.clone();
        let folder = |label: &str, path: std::path::PathBuf, file: bool| {
            let shown = path.display().to_string();
            h_flex()
                .gap_3()
                .py_1()
                .items_center()
                .child(div().w(px(140.0)).text_sm().child(label.to_owned()))
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .child(shown),
                )
                .child(
                    Button::new(SharedString::from(format!("open-{label}")))
                        .icon(IconName::FolderOpen)
                        .label("Open")
                        .ghost()
                        .xsmall()
                        .on_click(move |_, _, cx| {
                            if !file {
                                let _ = std::fs::create_dir_all(&path);
                            }
                            cx.open_with_system(&path);
                        }),
                )
        };
        let mut col = v_flex()
            .child(folder("Config folder", paths.config_dir.clone(), false))
            .child(folder("Config file", paths.config_file(), true))
            .child(folder("Data folder", paths.data_dir.clone(), false))
            .child(folder("Logs", paths.data_dir.join("logs"), false))
            .child(self.section_title("Retention", cx))
            .child(self.text_row(
                "data.history_retention_days",
                "History",
                "Days to keep what you opened.",
                FieldKind::Count { min: 1 },
                window,
                cx,
            ))
            .child(self.text_row(
                "data.http_cache_days",
                "HTTP cache",
                "Days to keep cached API answers.",
                FieldKind::Count { min: 1 },
                window,
                cx,
            ))
            .child(self.text_row(
                "data.session_events_days",
                "Session events",
                "Days to keep transcripts of closed rows.",
                FieldKind::Count { min: 1 },
                window,
                cx,
            ))
            .child(self.text_row(
                "data.notifications_days",
                "Notifications",
                "Days to keep notifications you read. Unread ones stay.",
                FieldKind::Count { min: 1 },
                window,
                cx,
            ))
            .child(
                h_flex().pt_3().gap_3().items_center().child(
                    Button::new("clear-cache")
                        .label("Clear cache")
                        .outline()
                        .small()
                        .on_click(cx.listener(|p, _, _, cx| p.clear_cache(cx))),
                ),
            );
        if let Some(note) = self.errors.get("cache") {
            col = col.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(note.clone()),
            );
        }
        col.child(self.backups_list(cx))
            .child(self.transfer_card(cx))
            .child(self.presets(cx))
    }

    /// Data → Backups: the daily and before-migration copies, Back up now, and Restore.
    fn backups_list(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme().clone();
        let mut col = v_flex()
            .gap_1()
            .child(self.section_title("Backups", cx))
            .child(div().text_sm().text_color(theme.muted_foreground).pb_2().child(
                "A copy of the database and config every day: the last 7 days, then one a week for 4 weeks. Restore puts one back when pabrica next starts, and keeps what it replaces as a before-restore copy. Tokens are never in a backup.",
            ))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("backup-now")
                            .label("Back up now")
                            .outline()
                            .small()
                            .on_click(cx.listener(|p, _, _, cx| p.backup_action(None, cx))),
                    )
                    .child(
                        Button::new("backup-folder")
                            .icon(IconName::FolderOpen)
                            .label("Open folder")
                            .ghost()
                            .small()
                            .on_click({
                                let dir = self.paths.data_dir.join("backups");
                                move |_, _, cx| {
                                    let _ = std::fs::create_dir_all(&dir);
                                    cx.open_with_system(&dir);
                                }
                            }),
                    ),
            );
        if let Some(note) = self.errors.get("backups") {
            col = col.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(note.clone()),
            );
        }
        if self.backups.is_empty() {
            col = col.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No backups yet."),
            );
        }
        for (i, b) in self.backups.iter().enumerate() {
            let name = b.name.clone();
            let what = if b.has_config {
                "database and config"
            } else {
                "database"
            };
            col = col.child(
                h_flex()
                    .gap_3()
                    .py_1()
                    .items_center()
                    .child(
                        div()
                            .w(px(220.0))
                            .text_sm()
                            .font_family(theme.mono_font_family.clone())
                            .child(b.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{what}, {}", size_label(b.bytes))),
                    )
                    .child(if b.restore_pending {
                        div()
                            .text_xs()
                            .text_color(theme.warning)
                            .child("Restores at next start")
                            .into_any_element()
                    } else {
                        Button::new(("backup-restore", i))
                            .label("Restore")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(move |p, _, _, cx| {
                                p.backup_action(Some(name.clone()), cx)
                            }))
                            .into_any_element()
                    }),
            );
        }
        col
    }

    /// Setup presets: save how work flows here as a file, or load someone else's.
    fn presets(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme().clone();
        let dir = self.paths.config_dir.join("presets");
        let mut col = v_flex()
            .gap_1()
            .child(self.section_title("Setup presets", cx))
            .child(div().text_sm().text_color(theme.muted_foreground).pb_2().child(
                "A preset holds the orchestrator, agents, pipelines, repos and notifications, never tokens or accounts. Save yours to share it; load one to start from someone else's setup. Loading saves your current setup first.",
            ))
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("preset-save")
                            .label("Save current setup")
                            .outline()
                            .small()
                            .on_click(cx.listener(|p, _, _, cx| {
                                p.save_preset("setup", cx);
                            })),
                    )
                    .child({
                        let dir = dir.clone();
                        Button::new("preset-folder")
                            .icon(IconName::FolderOpen)
                            .label("Open folder")
                            .ghost()
                            .small()
                            .on_click(move |_, _, cx| {
                                let _ = std::fs::create_dir_all(&dir);
                                cx.open_with_system(&dir);
                            })
                    }),
            );
        for (i, file) in pabrica_config::list_presets(&dir).into_iter().enumerate() {
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            col = col.child(
                h_flex()
                    .gap_3()
                    .py_0p5()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_family(theme.mono_font_family.clone())
                            .child(name),
                    )
                    .child(
                        Button::new(("preset-load", i))
                            .label("Load")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(move |p, _, _, cx| p.load_preset(&file, cx))),
                    ),
            );
        }
        if let Some(note) = self.errors.get("preset") {
            col = col.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(note.clone()),
            );
        }
        col
    }

    /// Writes the current setup to `presets/<prefix>-<time>.yaml`.
    fn save_preset(&mut self, prefix: &str, cx: &mut Context<Self>) -> Option<std::path::PathBuf> {
        let dir = self.paths.config_dir.join("presets");
        let file = dir.join(format!(
            "{prefix}-{}.yaml",
            chrono::Local::now().format("%Y-%m-%d-%H%M%S")
        ));
        let wrote = std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::write(&file, pabrica_config::preset_yaml(&self.value)));
        let note = match &wrote {
            Ok(()) => format!("Saved {}", file.display()),
            Err(e) => format!("Could not save the preset: {e}"),
        };
        self.errors.insert("preset".into(), note);
        cx.notify();
        wrote.ok().map(|_| file)
    }

    /// Saves the current setup as a backup, then merges `file`'s preset into the config.
    fn load_preset(&mut self, file: &std::path::Path, cx: &mut Context<Self>) {
        let patch = std::fs::read_to_string(file)
            .map_err(|e| format!("Could not read {}: {e}", file.display()))
            .and_then(|text| pabrica_config::preset_patch(&text));
        match patch {
            Ok(patch) => {
                if self.save_preset("before-load", cx).is_none() {
                    return;
                }
                self.patch("preset-load".into(), patch, cx);
                self.errors
                    .insert("preset".into(), format!("Loaded {}", file.display()));
            }
            Err(e) => {
                self.errors.insert("preset".into(), e);
            }
        }
        cx.notify();
    }
}

pub(super) fn card(cx: &Context<SettingsPage>) -> gpui::Div {
    let theme = cx.theme();
    v_flex()
        .gap_1()
        .p_4()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
}

fn form_bool(value: &Value, path: &str) -> bool {
    pabrica_config::lookup(value, path)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn page_slug(p: Page) -> &'static str {
    match p {
        Page::Board => "board",
        Page::Todo => "todo",
        Page::History => "history",
        Page::Devops => "devops",
        Page::Rest => "rest",
        Page::Logs => "logs",
        Page::Timesheet => "timesheet",
        Page::Prs => "prs",
        Page::Settings => "settings",
    }
}

fn iso(i: Isolation) -> &'static str {
    match i {
        Isolation::Worktree => "worktree",
        Isolation::Clone => "clone",
        Isolation::InPlace => "in_place",
    }
}

fn about(cx: &gpui::App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .child(
            div()
                .text_lg()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child("pabrica"),
        )
        .child(
            div()
                .text_sm()
                .child(format!("Version {}", crate::app::version())),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Versions follow semantic versioning: major.minor.patch."),
        )
}

impl SettingsPage {
    /// Pinned pages: web pages above Recent in the sidebar, each kept loaded once opened.
    fn pins(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let pins = self.config.ui.pins.clone();
        let mut col = v_flex()
            .gap_2()
            .child(div().text_lg().child("Pinned pages"))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Web pages above Recent in the sidebar. A click shows the page here, with no tab, and it stays loaded when you switch away.",
            ));
        for (i, pin) in pins.iter().enumerate() {
            let base = format!("ui.pins.{i}");
            let what = format!("the pin {}", pin.title);
            col = col.child(
                card(cx)
                    .p_2()
                    .gap_1()
                    .child(self.text_row(
                        &format!("{base}.title"),
                        "Title",
                        "The name in the sidebar.",
                        FieldKind::Text,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.url"),
                        "URL",
                        "The page to open.",
                        FieldKind::Url,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.icon"),
                        "Icon",
                        "An image URL. Blank uses the site's favicon.",
                        FieldKind::Optional,
                        window,
                        cx,
                    ))
                    .child(
                        h_flex().child(
                            Button::new(SharedString::from(format!("remove-pin-{i}")))
                                .label("Unpin")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_remove("ui.pins", i, what.clone(), window, cx)
                                })),
                        ),
                    ),
            );
        }
        col.child(
            h_flex().child(
                Button::new("add-pin")
                    .icon(IconName::Plus)
                    .label("Pin a page")
                    .outline()
                    .small()
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.add(
                            "ui.pins",
                            json!({"title": "New page", "url": "https://example.com"}),
                            cx,
                        )
                    })),
            ),
        )
    }
}

#[cfg(test)]
mod about_tests {
    #[test]
    fn the_version_is_semver() {
        let parts: Vec<&str> = crate::app::version()
            .split(['-', '+'])
            .next()
            .unwrap()
            .split('.')
            .collect();
        assert_eq!(parts.len(), 3, "{}", crate::app::version());
        assert!(
            parts.iter().all(|p| p.parse::<u64>().is_ok()),
            "{}",
            crate::app::version()
        );
    }
}

/// A file size in KB or MB, one decimal for MB.
pub fn size_label(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

#[cfg(test)]
mod size_tests {
    #[test]
    fn sizes_read_in_kb_or_mb() {
        assert_eq!(super::size_label(0), "0 KB");
        assert_eq!(super::size_label(1500), "2 KB");
        assert_eq!(super::size_label(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
    }
}

/// Right-click Copy on a setting: its title, help, config key and value, each when it has one.
fn copy_items(
    path: &str,
    title: &str,
    help: &str,
    value: Option<&Value>,
) -> Vec<(&'static str, String)> {
    let mut out = vec![("Copy title", title.to_owned())];
    if !help.is_empty() {
        out.push(("Copy help", help.to_owned()));
    }
    out.push(("Copy setting key", path.to_owned()));
    match value {
        Some(Value::String(s)) => out.push(("Copy value", s.clone())),
        Some(v @ (Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_))) => {
            out.push(("Copy value", v.to_string()))
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod copy_tests {
    use serde_json::json;

    #[test]
    fn a_setting_copies_its_text_key_and_value() {
        let got = super::copy_items("app.theme", "Theme", "", Some(&json!("dark")));
        let labels: Vec<_> = got.iter().map(|c| c.0).collect();
        assert_eq!(labels, ["Copy title", "Copy setting key", "Copy value"]);
        assert_eq!(got[2].1, "dark");
        let got = super::copy_items("ui.n", "N", "How many", Some(&json!(3)));
        assert_eq!(got[1], ("Copy help", "How many".to_owned()));
        assert_eq!(got[3].1, "3");
        assert_eq!(super::copy_items("x.y", "X", "", None).len(), 2);
    }
}

/// The time on this PC's clock, with the date when it is not today's.
fn clock(t: pabrica_core::Timestamp, now: pabrica_core::Timestamp) -> String {
    let day = |t| crate::local_time(t, "%F");
    crate::local_time(
        t,
        if day(t) == day(now) {
            "%H:%M"
        } else {
            "%-d %b %H:%M"
        },
    )
}

#[cfg(test)]
mod clock_tests {
    use chrono::{Duration, Local, TimeZone as _, Utc};

    #[test]
    fn a_time_on_another_day_shows_its_date() {
        let at = |d, h, m| {
            let t = Local.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
            t.with_timezone(&Utc)
        };
        let now = at(23, 0, 10);
        assert_eq!(super::clock(at(23, 0, 5), now), "00:05");
        assert_eq!(
            super::clock(now - Duration::minutes(20), now),
            "22 Dec 23:50"
        );
        assert_eq!(super::clock(at(24, 1, 0), at(23, 23, 0)), "24 Dec 01:00");
    }
}
