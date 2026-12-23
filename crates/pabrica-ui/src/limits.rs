//! A slim bar under the top bar when Claude usage reaches 80% of the 5-hour or weekly limit.

use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Styled, Task, Window, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex};
use pabrica_core::{ClaudeLimits, Command, EngineHandle, Reply, Topic, Topics, limit_warning};

const THRESHOLD: f32 = 0.8;

pub struct LimitsBanner {
    engine: EngineHandle,
    limits: ClaudeLimits,
    /// The report I closed the banner on; it comes back when the report changes.
    dismissed: Option<ClaudeLimits>,
    _watch: Task<()>,
}

impl LimitsBanner {
    pub fn new(engine: EngineHandle, cx: &mut Context<Self>) -> Self {
        let events = engine.subscribe(Topics::of(&[Topic::Orchestrator]));
        let watch = cx.spawn(async move |this, cx| {
            while events.recv_async().await.is_ok() {
                while events.try_recv().is_ok() {}
                if this.update(cx, |s, cx| s.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let mut s = Self {
            engine,
            limits: ClaudeLimits::default(),
            dismissed: None,
            _watch: watch,
        };
        s.refresh(cx);
        s
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Reply::Orchestrator(o)) = engine.call(Command::OrchestratorStatus).await {
                let _ = this.update(cx, |s, cx| {
                    if s.limits != o.claude_limits {
                        s.limits = o.claude_limits;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

impl LimitsBanner {
    /// Hides the bar until usage changes. False when it does not show.
    pub fn hide(&mut self, cx: &mut Context<Self>) -> bool {
        let now = chrono::Utc::now();
        let shows = self.dismissed.as_ref() != Some(&self.limits)
            && limit_warning(&self.limits, THRESHOLD, now, crate::history::local_tz()).is_some();
        if shows {
            self.dismissed = Some(self.limits.clone());
            cx.notify();
        }
        shows
    }
}

impl Render for LimitsBanner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dismissed.as_ref() == Some(&self.limits) {
            return div().into_any_element();
        }
        let now = chrono::Utc::now();
        let Some(text) = limit_warning(&self.limits, THRESHOLD, now, crate::history::local_tz())
        else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        h_flex()
            .w_full()
            .px_3()
            .py_0p5()
            .gap_2()
            .bg(theme.warning.opacity(0.15))
            .border_b_1()
            .border_color(theme.warning)
            .text_sm()
            .text_color(theme.foreground)
            .child(div().flex_1().child(SharedString::from(text)))
            .child(
                Button::new("claude-limits-dismiss")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tooltip(crate::toast::hide_tip("Hide until usage changes", cx))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.hide(cx);
                    })),
            )
            .into_any_element()
    }
}
