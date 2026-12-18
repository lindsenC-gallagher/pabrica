//! What each settings section draws. Every control reads the config and writes one key.

use gpui::{
    AnyElement, Context, Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use pabrica_config::{Isolation, ThemeChoice};
use pabrica_core::{
    Appearance, HealthState, ModelPolicy, NotificationKind, NotifyGroup, Page, Skill,
};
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
            Section::Models => self.models(window, cx).into_any_element(),
            Section::Usage => self.usage_section(cx).into_any_element(),
            Section::Repositories => self.repos(window, cx).into_any_element(),
            Section::Pipelines => self.pipelines(window, cx).into_any_element(),
            Section::Notifications => self.notifications(window, cx).into_any_element(),
            Section::Github => self
                .accounts(Provider::Github, window, cx)
                .into_any_element(),
            Section::Ado => self.accounts(Provider::Ado, window, cx).into_any_element(),
            Section::Gitlab => self
                .accounts(Provider::Gitlab, window, cx)
                .into_any_element(),
            Section::Network => self.network(window, cx).into_any_element(),
            Section::Appearance => self.appearance(window, cx).into_any_element(),
            Section::Keyboard => self.keyboard(window, cx).into_any_element(),
            Section::Data => self.data(window, cx).into_any_element(),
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
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(div().text_sm().child(title.to_owned()));
        if !help.is_empty() {
            left = left.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(help.to_owned()),
            );
        }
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
        col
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

    fn text_row(
        &mut self,
        path: &str,
        title: &str,
        help: &str,
        kind: FieldKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let width = match kind {
            FieldKind::Count { .. } | FieldKind::Fraction => 90.0,
            FieldKind::Url | FieldKind::Optional | FieldKind::List => 360.0,
            _ => 220.0,
        };
        let input = self.text(path, kind, width, window, cx);
        self.row(path, title, help, input, cx)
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
    fn choice(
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
            .child(text.to_owned())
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
                "Agents pick up ready work without being told.",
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
                "Max parallel agents",
                "Lowering it stops new sessions; running ones finish.",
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
            .child(self.section_title("Roster", cx))
            .child(self.roster(window, cx))
            .child(self.section_title("Sessions", cx))
            .child(self.text_row(
                "agents.chat_model",
                "Ask Claude model",
                "Any model alias, such as opus or fable.",
                FieldKind::Model,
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
                "Share of the context window at which a session is compacted.",
                FieldKind::Fraction,
                window,
                cx,
            ))
            .child(self.text_row(
                "agents.context.fresh_at",
                "Start fresh at",
                "Share at which a session hands off to a new one.",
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
                "Permission rules task sessions get on your own repos, comma separated, e.g. Bash(cargo test *). Each repo can add its own in the file.",
                FieldKind::List,
                window,
                cx,
            ));
        col
    }

    fn roster(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let header = h_flex()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().w(px(180.0)).child("Name"))
            .child(div().w(px(200.0)).child("Model"))
            .child(div().w(px(60.0)).child("On"));
        let me = h_flex()
            .gap_2()
            .py_1()
            .text_sm()
            .child(div().w(px(180.0)).child("Me"))
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("Human. You are always present and take approvals and merges."),
            );
        let mut table = v_flex().gap_1().child(header).child(me);
        let roster = self.config.agents.roster.clone();
        for (i, a) in roster.iter().enumerate() {
            let base = format!("agents.roster.{i}");
            let name = self.text(&format!("{base}.name"), FieldKind::Text, 180.0, window, cx);
            // What this agent takes; give the costly model only the skills that need it.
            let ticked = form::skills_of(&self.value, i);
            let mut skills = h_flex().gap_3().pl_1().text_xs();
            for skill in Skill::ALL {
                let on = ticked.contains(&skill);
                let key = format!("{base}.skills");
                skills = skills.child(
                    Checkbox::new(SharedString::from(format!("skill-{i}-{skill:?}")))
                        .label(skill.label())
                        .checked(on)
                        .disabled(on && ticked.len() == 1)
                        .on_click(cx.listener(move |p, on: &bool, _, cx| {
                            let list = form::toggled_skills(&p.value, i, skill, *on);
                            p.set(&key, list, cx);
                        })),
                );
            }
            let model_path = format!("{base}.model");
            let model = self.text(&model_path, FieldKind::Model, 150.0, window, cx);
            let picker = self.model_picker(&model_path, &a.model, cx);
            let enabled = self.switch(&format!("{base}.enabled"), cx);
            let what = a.name.clone();
            let remove = Button::new(SharedString::from(format!("remove-agent-{i}")))
                .icon(IconName::Delete)
                .ghost()
                .xsmall()
                .on_click(cx.listener(move |p, _, window, cx| {
                    p.confirm_remove("agents.roster", i, what.clone(), window, cx)
                }));
            let mut row = v_flex().child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(name)
                    .child(h_flex().w(px(200.0)).gap_1().child(model).child(picker))
                    .child(div().w(px(60.0)).child(enabled))
                    .child(remove),
            );
            row = row.child(skills);
            for p in ["name", "skills", "model", "enabled"].map(|f| format!("{base}.{f}")) {
                if let Some(e) = self.errors.get(&p) {
                    row = row.child(div().text_xs().text_color(theme.danger).child(e.clone()));
                }
            }
            table = table.child(row);
        }
        let taken: Vec<String> = roster.iter().map(|a| a.name.clone()).collect();
        table.child(
            h_flex().pt_1().child(
                Button::new("add-agent")
                    .icon(IconName::Plus)
                    .label("Add agent")
                    .outline()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.add("agents.roster", form::new_agent(&taken), cx)
                    })),
            ),
        )
    }

    /// Quick picks for a model field. Other aliases can be typed into the field.
    fn model_picker(
        &self,
        path: &str,
        current: &ModelPolicy,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let key = path.to_owned();
        let shown = String::from(current.clone());
        Button::new(id("model-pick", path))
            .icon(IconName::ChevronDown)
            .ghost()
            .xsmall()
            .dropdown_menu(move |mut menu, _, _| {
                for m in form::MODEL_CHOICES {
                    let (this, key) = (this.clone(), key.clone());
                    menu = menu.item(PopupMenuItem::new(m).checked(shown == m).on_click(
                        move |_, _, cx| {
                            let _ = this.update(cx, |p, cx| {
                                p.fields.remove(&key);
                                p.set(&key, json!(m), cx)
                            });
                        },
                    ));
                }
                menu
            })
    }

    fn repos(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut col =
            v_flex()
                .gap_3()
                .child(div().text_sm().text_color(theme.muted_foreground).child(
                    "Local repos agents may work in. Each row gets its own worktree by default.",
                ));
        let repos = self.config.repos.clone();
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
            col = col.child(
                card(cx)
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
                        "Full paths of existing clones rows take turns in, comma separated. Overrides isolation.",
                        FieldKind::List,
                        window,
                        cx,
                    ))
                    .child(
                        h_flex().child(
                            Button::new(SharedString::from(format!("remove-repo-{i}")))
                                .label("Remove repo")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_remove("repos", i, what.clone(), window, cx)
                                })),
                        ),
                    ),
            );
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
                            let item = json!({"id": format!("repo-{}", n + 1), "path": here, "isolation": "worktree"});
                            p.add("repos", item, cx)
                        })),
                )
                .child(
                    Button::new("scan-repos")
                        .icon(IconName::Search)
                        .label(format!("Scan {}", root.display()))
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
                        .child(self.text_row(
                            &format!("{base}.user"),
                            "User",
                            "Your login, for mentions and \"not by me\".",
                            FieldKind::Optional,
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
                            "e.g. https://tfs.example.com/tfs/DefaultCollection",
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
                            "e.g. https://gitlab.com",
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
                    .map(|t| format!(", last poll {}", t.format("%H:%M")))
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
                                .map(|t| format!(" until {}", t.format("%H:%M")))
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

    fn pipelines(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let mut col = v_flex().child(
            div()
                .pb_2()
                .text_sm()
                .text_color(muted)
                .child("The tasks a new row gets, in order. Write task kinds separated by commas; start one with + to run it alongside the one before. Clear a field to use the built-in list. Existing rows keep their tasks."),
        );
        for kind in pabrica_core::RowKind::ALL {
            let slug = enum_text(serde_json::to_value(kind));
            let path = format!("pipelines.{slug}");
            let input = self.text(&path, FieldKind::Pipeline, 420.0, window, cx);
            let overridden = !matches!(
                pabrica_config::lookup(&self.value, &path),
                None | Some(Value::Null)
            );
            let key = path.clone();
            let reset = Button::new(id("reset", &path))
                .label("Reset")
                .ghost()
                .small()
                .disabled(!overridden)
                .on_click(cx.listener(move |p, _, _, cx| {
                    p.fields.remove(&key);
                    p.set(&key, Value::Null, cx);
                }));
            let builtin = form::default_pipeline_text(kind);
            let help = if builtin.is_empty() {
                "Built-in: no tasks".to_owned()
            } else {
                format!("Built-in: {builtin}")
            };
            let control = h_flex().gap_2().child(input).child(reset);
            col = col.child(self.row(&path, kind.label(), &help, control, cx));
        }
        col
    }

    fn notifications(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut col = v_flex().child(self.text_row(
            "notifications.quiet_hours",
            "Quiet hours",
            "No toasts between these times, e.g. 22:00-07:00. The feed still fills. Blank turns them off.",
            FieldKind::QuietHours,
            window,
            cx,
        ));
        // Each event: in the app, an OS notification (when pabrica is not in front), both or neither.
        for group in NotifyGroup::ALL {
            let head = h_flex()
                .child(div().flex_1().child(self.section_title(group.label(), cx)))
                .child(
                    h_flex()
                        .gap_4()
                        .pt_4()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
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
                let tick = |id: &str, on: bool, os: bool, cx: &mut Context<Self>| {
                    let key = path.clone();
                    div().w(px(56.0)).child(
                        Checkbox::new(SharedString::from(format!("{id}-{path}")))
                            .checked(on)
                            .on_click(cx.listener(move |p, on: &bool, _, cx| {
                                let mut ch = form::channel_for(&p.value, kind);
                                if os {
                                    ch.os = *on;
                                } else {
                                    ch.in_app = *on;
                                }
                                p.set(&key, json!({ "in_app": ch.in_app, "os": ch.os }), cx);
                            })),
                    )
                };
                let control = h_flex()
                    .gap_4()
                    .child(tick("in-app", ch.in_app, false, cx))
                    .child(tick("os", ch.os, true, cx));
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
            .child(self.text_row(
                "appearance.font_family",
                "Font",
                "An installed font, e.g. JetBrains Mono or Segoe UI. The theme's font is used if it is not installed.",
                FieldKind::Text,
                window,
                cx,
            ))
            .child(self.switch_row(
                "ui.webview",
                "Open code links in pabrica",
                "GitHub, GitLab and Azure DevOps links open in pabrica's web view. Right-click a link to open it in your browser.",
                cx,
            ))
            .child(self.section_title("Themes", cx))
            .child(list);
        if self.preview.is_some() {
            col = col.child(
                h_flex().pt_2().child(
                    Button::new("end-preview")
                        .label("End preview")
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
                "Vim adds Shift+H/J/K/L to move between panes, Ctrl+F and Ctrl+B for forward \
                 and back, and Space for a menu of commands. Ctrl+B no longer collapses the \
                 sidebar (Space E does) and Shift+H no longer holds a row (Space W H does).",
                style,
                cx,
            ))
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
            col = col.child(row);
        }
        col
    }

    fn network(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex().child(self.text_row(
            "network.proxy",
            "Proxy",
            "One http:// or https:// proxy for GitHub, GitLab and Azure DevOps, \
             e.g. http://proxy.corp:8080. Leave blank to use HTTPS_PROXY, HTTP_PROXY \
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
                        .font_family("monospace")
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
        col
    }
}

fn card(cx: &Context<SettingsPage>) -> gpui::Div {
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
