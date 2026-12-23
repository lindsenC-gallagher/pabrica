//! Snooze asks how long: a small modal shared by notifications and todos.

use std::rc::Rc;

use chrono::{DateTime, Datelike, Duration, Local, NaiveTime, TimeZone, Utc};
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Global, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder as _,
};
use gpui_component::{
    ActiveTheme, Sizable, WindowExt,
    input::{Escape, Input, InputEvent, InputState},
    v_flex,
};

gpui::actions!(snooze_picker, [Next, Prev, Pick]);

const CONTEXT: &str = "SnoozePicker";

/// The common choices, each with its number key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Min15,
    Hour1,
    Hours3,
    Tomorrow,
    Monday,
}

impl Choice {
    pub const ALL: [Choice; 5] = [
        Choice::Min15,
        Choice::Hour1,
        Choice::Hours3,
        Choice::Tomorrow,
        Choice::Monday,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Choice::Min15 => "15 min",
            Choice::Hour1 => "1 hour",
            Choice::Hours3 => "3 hours",
            Choice::Tomorrow => "Tomorrow 09:00",
            Choice::Monday => "Next Monday 09:00",
        }
    }

    /// When it comes back, from local time `now`.
    pub fn until<Tz: TimeZone>(self, now: DateTime<Tz>) -> DateTime<Utc> {
        match self {
            Choice::Min15 => now.to_utc() + Duration::minutes(15),
            Choice::Hour1 => now.to_utc() + Duration::hours(1),
            Choice::Hours3 => now.to_utc() + Duration::hours(3),
            Choice::Tomorrow => at(&now, 1, NaiveTime::from_hms_opt(9, 0, 0)),
            Choice::Monday => {
                let ahead = 7 - now.weekday().num_days_from_monday() as i64;
                at(&now, ahead, NaiveTime::from_hms_opt(9, 0, 0))
            }
        }
    }
}

/// Local `time` `days` after `now`'s date, in UTC; an hour on if that time does not exist.
fn at<Tz: TimeZone>(now: &DateTime<Tz>, days: i64, time: Option<NaiveTime>) -> DateTime<Utc> {
    let date = now.date_naive() + Duration::days(days);
    let t = date.and_time(time.unwrap_or_default());
    now.timezone()
        .from_local_datetime(&t)
        .earliest()
        .map_or_else(|| now.to_utc() + Duration::hours(1), |d| d.to_utc())
}

/// Reads a typed value: "45m", "2h", "3d", or a clock time like "16:30" (tomorrow if it has
/// passed today).
pub fn parse<Tz: TimeZone>(text: &str, now: DateTime<Tz>) -> Option<DateTime<Utc>> {
    let t = text.trim().to_lowercase();
    if let Ok(time) = NaiveTime::parse_from_str(&t, "%H:%M") {
        let today = at(&now, 0, Some(time));
        return Some(if today > now.to_utc() {
            today
        } else {
            at(&now, 1, Some(time))
        });
    }
    let unit = t.chars().last()?;
    let n: i64 = t[..t.len() - unit.len_utf8()].trim().parse().ok()?;
    if n <= 0 {
        return None;
    }
    let d = match unit {
        'm' => Duration::minutes(n),
        'h' => Duration::hours(n),
        'd' => Duration::days(n),
        _ => return None,
    };
    Some(now.to_utc() + d)
}

/// What a pick does with the time chosen.
pub type OnPick = Rc<dyn Fn(DateTime<Utc>, &mut Window, &mut App)>;

/// The line the cursor was on when the last pick was made; the custom box is the last line.
struct Last(usize);
impl Global for Last {}

struct Bound;
impl Global for Bound {}

const CUSTOM: usize = Choice::ALL.len();

pub struct SnoozePicker {
    cursor: usize,
    focus: FocusHandle,
    custom: Entity<InputState>,
    error: Option<String>,
    /// What its typed time is kept under.
    id: String,
    on_pick: OnPick,
    _sub: gpui::Subscription,
}

/// Opens the picker; `on_pick` runs with the chosen time after the modal closes.
/// A typed time is kept for `item` only.
pub fn open(
    title: &str,
    item: &str,
    on_pick: impl Fn(DateTime<Utc>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    if !cx.has_global::<Bound>() {
        cx.set_global(Bound);
        let c = Some("SnoozePicker && !Input");
        cx.bind_keys([
            KeyBinding::new("j", Next, c),
            KeyBinding::new("down", Next, c),
            KeyBinding::new("k", Prev, c),
            KeyBinding::new("up", Prev, c),
            KeyBinding::new("enter", Pick, c),
        ]);
    }
    let cursor = cx.try_global::<Last>().map_or(1, |l| l.0);
    let on_pick: OnPick = Rc::new(on_pick);
    let id = format!("snooze {item}");
    let view = cx.new(|cx| {
        let custom = cx.new(|cx| InputState::new(window, cx).placeholder("45m, 2h, 3d or 16:30"));
        crate::kept::keep_text(&id, &custom, window, cx);
        let sub = cx.subscribe_in(
            &custom,
            window,
            |p: &mut SnoozePicker, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    p.cursor = CUSTOM;
                    p.pick(window, cx);
                }
            },
        );
        SnoozePicker {
            cursor,
            focus: cx.focus_handle(),
            custom,
            error: None,
            id,
            on_pick,
            _sub: sub,
        }
    });
    let focus = view.read(cx).focus.clone();
    let title = SharedString::from(format!(
        "{title}  (1-5 picks · j k move · Enter picks · Esc cancels)"
    ));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title.clone())
            .w(gpui::px(440.0))
            // A time it cannot read keeps it open; a pick closes it itself.
            .on_ok(|_, _, _| false)
            .child(view.clone())
    });
    window.focus(&focus, cx);
}

impl SnoozePicker {
    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let until = match Choice::ALL.get(self.cursor) {
            Some(c) => c.until(Local::now()),
            None => {
                let text = self.custom.read(cx).value().to_string();
                match parse(&text, Local::now()) {
                    Some(t) => t,
                    None => {
                        self.error =
                            Some(format!("Can't read \"{text}\". Try 45m, 2h, 3d or 16:30."));
                        self.custom.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                        return;
                    }
                }
            }
        };
        cx.set_global(Last(self.cursor));
        crate::kept::sent(&self.id, cx);
        window.close_dialog(cx);
        (self.on_pick)(until, window, cx);
    }

    fn go(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = ix.min(CUSTOM);
        if self.cursor == CUSTOM {
            self.custom.update(cx, |s, cx| s.focus(window, cx));
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }
}

impl Render for SnoozePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Local::now();
        let mut list = v_flex().gap_0p5();
        for (i, c) in Choice::ALL.iter().enumerate() {
            let when = c.until(now).with_timezone(&Local).format("%a %H:%M");
            list = list.child(
                div()
                    .id(("snooze-pick", i))
                    .flex()
                    .justify_between()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_sm()
                    .map(|d| crate::theme::keyboard_cursor(d, i == self.cursor, true, cx))
                    .on_click(cx.listener(move |p, _, w, cx| {
                        p.cursor = i;
                        p.pick(w, cx);
                    }))
                    .child(format!("{}  {}", i + 1, c.label()))
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(when.to_string()),
                    ),
            );
        }
        let on_custom = self.cursor == CUSTOM;
        v_flex()
            .id("snooze-picker")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .gap_2()
            .text_color(cx.theme().foreground)
            // Out of the box, back to the list. The next Esc closes the picker.
            .on_action(cx.listener(|p, _: &Escape, w, cx| w.focus(&p.focus, cx)))
            .on_action(cx.listener(|p, _: &Next, w, cx| p.go(p.cursor + 1, w, cx)))
            .on_action(cx.listener(|p, _: &Prev, w, cx| p.go(p.cursor.saturating_sub(1), w, cx)))
            .on_action(cx.listener(|p, _: &Pick, w, cx| p.pick(w, cx)))
            .on_key_down(cx.listener(|p, ev: &gpui::KeyDownEvent, w, cx| {
                let k = &ev.keystroke;
                if let Some(d) = k
                    .key
                    .parse::<usize>()
                    .ok()
                    .filter(|d| (1..=Choice::ALL.len()).contains(d))
                    && !k.modifiers.modified()
                    && p.focus.is_focused(w)
                {
                    p.cursor = d - 1;
                    p.pick(w, cx);
                }
            }))
            .child(list)
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .map(|d| crate::theme::keyboard_cursor(d, on_custom, true, cx))
                    .child(Input::new(&self.custom).small()),
            )
            .children(
                self.error
                    .clone()
                    .map(|e| div().text_xs().text_color(cx.theme().danger).child(e)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn thu_afternoon() -> DateTime<FixedOffset> {
        let nz = FixedOffset::east_opt(13 * 3600).unwrap();
        nz.with_ymd_and_hms(2026, 12, 17, 15, 30, 0).unwrap()
    }

    fn local(t: DateTime<Utc>) -> String {
        let nz = FixedOffset::east_opt(13 * 3600).unwrap();
        t.with_timezone(&nz).format("%a %d %H:%M").to_string()
    }

    #[test]
    fn common_choices_from_a_thursday_afternoon() {
        let now = thu_afternoon();
        let got: Vec<String> = Choice::ALL.iter().map(|c| local(c.until(now))).collect();
        assert_eq!(
            got,
            [
                "Thu 17 15:45",
                "Thu 17 16:30",
                "Thu 17 18:30",
                "Fri 18 09:00",
                "Mon 21 09:00"
            ]
        );
    }

    #[test]
    fn typed_values_read_minutes_hours_days_and_clock_times() {
        let now = thu_afternoon();
        let p = |s: &str| parse(s, now).map(local);
        assert_eq!(p("45m").as_deref(), Some("Thu 17 16:15"));
        assert_eq!(p(" 2H ").as_deref(), Some("Thu 17 17:30"));
        assert_eq!(p("3d").as_deref(), Some("Sun 20 15:30"));
        assert_eq!(p("16:30").as_deref(), Some("Thu 17 16:30"));
        assert_eq!(
            p("09:00").as_deref(),
            Some("Fri 18 09:00"),
            "passed today: tomorrow"
        );
        assert_eq!(p("soon"), None);
        assert_eq!(p("0h"), None);
        assert_eq!(p(""), None);
    }
}
