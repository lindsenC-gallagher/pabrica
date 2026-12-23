//! Suggestions in the `.http` editor. What to say comes from `pabrica_http`, as sending does.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, Task, Window};
use gpui_base::input::Lsp;
use gpui_component::input::{CompletionProvider, Rope, RopeExt as _};
use lsp_types as lt;
use pabrica_http::{Variables, parse_env};

use super::logic::ENV_FILE;

/// What the page knows about variables. Shared, as the editor asks while the page is busy.
#[derive(Default)]
pub struct Known {
    pub dir: PathBuf,
    pub env: Option<String>,
    /// The environment's keystore keys and whether each is set.
    pub secrets: Vec<(String, bool)>,
}

impl Known {
    /// Runs `f` with `text`'s variables and the env file as saved, which is what a send reads.
    fn with<R>(&self, text: &str, f: impl FnOnce(&Variables) -> R) -> R {
        let envs = std::fs::read_to_string(self.dir.join(ENV_FILE))
            .ok()
            .and_then(|t| parse_env(&t).ok())
            .unwrap_or_default();
        f(&Variables {
            file: &pabrica_http::variables(text),
            envs: &envs,
            env: self.env.as_deref(),
            is_set: &|k| self.secrets.iter().find(|(n, _)| n == k).map(|(_, s)| *s),
        })
    }
}

/// Room for where a variable is from, and the typed part marked without its `{{`.
pub fn set_up_list(lsp: &mut Lsp) {
    lsp.completion_menu.max_width = gpui::px(480.0);
    lsp.set_completion_highlighter(Rc::new(|typed, item| {
        gpui_base::input::highlight_contains(typed.trim_start_matches('{').trim(), item)
    }));
}

/// The editor's hooks into [`Known`].
#[derive(Clone, Default)]
pub struct Assist(pub Rc<RefCell<Known>>);

impl CompletionProvider for Assist {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: lt::CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<lt::CompletionResponse>> {
        let asked = trigger.trigger_kind == lt::CompletionTriggerKind::INVOKED;
        let s = text.to_string();
        let found = self
            .0
            .borrow()
            .with(&s, |v| pabrica_http::suggest(&s, offset, asked, v));
        let items = found.map_or_else(Vec::new, |(range, items)| {
            let range = lt::Range::new(
                text.offset_to_position(range.start),
                text.offset_to_position(range.end),
            );
            items
                .into_iter()
                .map(|i| lt::CompletionItem {
                    label: i.label,
                    detail: (!i.detail.is_empty()).then_some(i.detail),
                    text_edit: Some(lt::CompletionTextEdit::Edit(lt::TextEdit {
                        range,
                        new_text: i.insert,
                    })),
                    ..Default::default()
                })
                .collect()
        });
        Task::ready(Ok(lt::CompletionResponse::Array(items)))
    }

    /// Typing asks, a paste or a new line does not. Two characters: the editor closes a brace.
    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        (1..=2).contains(&new_text.chars().count()) && !new_text.contains('\n')
    }
}
