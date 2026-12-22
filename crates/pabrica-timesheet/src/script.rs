//! The scripts the Timesheet page runs inside the signed-in Outlook and OnePlan pages, and the
//! messages they post back with `window.ipc`. Every call is same-origin from the page itself,
//! so the user's own session applies and pabrica never sees a cookie or token.

use jiff::Timestamp;
use jiff::civil::Date;
use serde_json::{Value, json};

use crate::oneplan::FillPlan;

/// The `kind` every script message carries.
pub const MESSAGE_KIND: &str = "pabrica.script";

/// What a running script said.
#[derive(Clone, Debug, PartialEq)]
pub enum ScriptEvent {
    Progress(String),
    Done(Result<Value, String>),
}

/// Reads a script message's body (`{kind, id, progress}` or `{kind, id, done, ok, result|error}`).
pub fn parse_event(body: &Value) -> Option<ScriptEvent> {
    if body.get("done").and_then(Value::as_bool) == Some(true) {
        let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(false);
        return Some(ScriptEvent::Done(if ok {
            Ok(body.get("result").cloned().unwrap_or(Value::Null))
        } else {
            Err(body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("the script failed")
                .to_owned())
        }));
    }
    body.get("progress")
        .and_then(Value::as_str)
        .map(|p| ScriptEvent::Progress(p.to_owned()))
}

/// Wraps an async script body so it posts its result, or its error, under `id`. The body may
/// call `progress(text)`, and returns `KEEP_OPEN` when something else posts the end.
pub fn wrap(id: &str, body: &str) -> String {
    let id = Value::String(id.to_owned());
    format!(
        r#"(() => {{
  const __id = {id};
  const KEEP_OPEN = {{}};
  const post = m => window.ipc.postMessage(JSON.stringify(Object.assign({{ kind: '{MESSAGE_KIND}', id: __id }}, m)));
  const progress = text => post({{ progress: String(text) }});
  (async () => {{
{body}
  }})().then(
    result => {{ if (result !== KEEP_OPEN) post({{ done: true, ok: true, result }}); }},
    e => post({{ done: true, ok: false, error: String((e && e.message) || e) }}));
}})();"#
    )
}

/// Reads the week's calendar from Outlook on the web. Tries Outlook's own `service.svc`
/// actions `GetCalendarView` then `FindItem`, then the Outlook REST calendar view, and brings
/// every answer back for `outlook::parse_read`. Times come in UTC.
pub fn outlook_read(start: Timestamp, end: Timestamp) -> String {
    let (start, end) = (json!(start.to_string()), json!(end.to_string()));
    format!(
        r#"const start = {start}, end = {end};
const canary = (document.cookie.match(/(?:^|;\s*)X-OWA-CANARY=([^;]+)/i) || [])[1];
const auth = window.__pabricaOwaAuth;
const attempts = [];
const call = async (via, url, init) => {{
  try {{
    const r = await fetch(url, Object.assign({{ credentials: 'include' }}, init));
    const t = await r.text();
    let body = null;
    try {{ body = JSON.parse(t); }} catch (e) {{ body = null; }}
    attempts.push({{ via, status: r.status, body }});
    return r.status === 200 ? body : null;
  }} catch (e) {{
    attempts.push({{ via, status: 0, body: {{ error: {{ message: String((e && e.message) || e) }} }} }});
    return null;
  }}
}};
const owa = (action, body) => {{
  const headers = {{ 'content-type': 'application/json; charset=utf-8', action, 'x-req-source': 'Calendar' }};
  if (canary) headers['x-owa-canary'] = canary;
  if (auth) headers['authorization'] = auth;
  return call(action, '/owa/service.svc?action=' + action + '&app=Calendar', {{ method: 'POST', headers, body: JSON.stringify(body) }});
}};
const Header = {{ __type: 'JsonRequestHeaders:#Exchange', RequestServerVersion: 'V2018_01_08',
  TimeZoneContext: {{ __type: 'TimeZoneContext:#Exchange', TimeZoneDefinition: {{ __type: 'TimeZoneDefinitionType:#Exchange', Id: 'UTC' }} }} }};
const calendar = {{ __type: 'DistinguishedFolderId:#Exchange', Id: 'calendar' }};
progress('Asking Outlook for the week (GetCalendarView)');
let b = await owa('GetCalendarView', {{ __type: 'GetCalendarViewJsonRequest:#Exchange', Header,
  Body: {{ __type: 'GetCalendarViewRequest:#Exchange', CalendarId: {{ __type: 'TargetFolderId:#Exchange', BaseFolderId: calendar }}, RangeStart: start, RangeEnd: end }} }});
if (b && b.Body && Array.isArray(b.Body.Items)) return {{ attempts }};
progress('Asking Outlook for the week (FindItem)');
const prop = f => ({{ __type: 'PropertyUri:#Exchange', FieldURI: f }});
b = await owa('FindItem', {{ __type: 'FindItemJsonRequest:#Exchange', Header,
  Body: {{ __type: 'FindItemRequest:#Exchange', Traversal: 'Shallow', ParentFolderIds: [calendar],
    ItemShape: {{ __type: 'ItemResponseShape:#Exchange', BaseShape: 'IdOnly',
      AdditionalProperties: ['Subject', 'Start', 'End', 'IsAllDayEvent', 'IsCancelled', 'LegacyFreeBusyStatus'].map(prop) }},
    Paging: {{ __type: 'CalendarPageView:#Exchange', StartDate: start, EndDate: end }} }} }});
if (b && b.Body && b.Body.ResponseMessages) {{
  const m = b.Body.ResponseMessages.Items && b.Body.ResponseMessages.Items[0];
  if (m && m.RootFolder && Array.isArray(m.RootFolder.Items)) return {{ attempts }};
}}
if (auth) {{
  progress('Asking Outlook for the week (REST)');
  const q = '?startDateTime=' + encodeURIComponent(start) + '&endDateTime=' + encodeURIComponent(end) +
    '&$select=Subject,Start,End,IsAllDay,IsCancelled,ShowAs&$top=500';
  await call('rest', '/api/v2.0/me/calendarview' + q, {{ headers: {{ authorization: auth, prefer: 'outlook.timezone="UTC"' }} }});
}}
return {{ attempts }};"#
    )
}

const ONEPLAN_HELPERS: &str = r#"const H = { 'X-Requested-With': 'XMLHttpRequest', 'Content-Type': 'application/json; charset=utf-8' };
const get = async url => {
  const r = await fetch(url, { headers: H, credentials: 'include' });
  const t = await r.text();
  if (r.status !== 200) throw new Error(url.split('?')[0] + ': HTTP ' + r.status + '. Sign in to OnePlan in its tab, then try again.');
  try { return JSON.parse(t); } catch (e) { throw new Error(url.split('?')[0] + ' did not answer JSON. Sign in to OnePlan in its tab, then try again.'); }
};
"#;

/// Reads OnePlan's periods and the lines of every period that holds a day of the week, plus
/// the current period (for the task sync). The result is for `oneplan::parse_week`.
pub fn oneplan_read(week: &[Date]) -> String {
    let dates = json!(week.iter().map(Date::to_string).collect::<Vec<_>>());
    format!(
        r#"{ONEPLAN_HELPERS}const dates = {dates};
progress('Reading OnePlan periods');
const initial = await get('/api/ts/initial');
const periods = Array.isArray(initial.Periods) ? initial.Periods : [];
const want = [];
for (const p of periods) {{
  const a = String(p.PeriodStart).slice(0, 10), z = String(p.PeriodEnd).slice(0, 10);
  if ((p.CurrentPeriod === 1 || dates.some(d => d >= a && d <= z)) && !want.includes(p.PeriodId)) want.push(p.PeriodId);
}}
const lines = {{}};
for (const id of want) {{
  progress('Reading OnePlan lines');
  lines[id] = await get('/api/ts/Timesheet/Lines?PeriodId=' + encodeURIComponent(id) + '&UserId=null&MyApprovals=false');
}}
return {{ initial: {{ Classes: initial.Classes || [], Periods: periods }}, lines }};"#
    )
}

/// Ticks the row-select boxes of the named rows on OnePlan's grid, so the user can submit
/// without ticking them by hand. Client-side only: a tick sends nothing to OnePlan.
const TICK_FN: &str = r#"function (wanted) {
  var rows = Array.prototype.slice.call(document.querySelectorAll('tr.x-grid-row'))
    .filter(function (r) { return r.className.indexOf('x-grid-row-total') < 0; });
  if (rows.length === 0) return { ok: false, error: 'no timesheet rows found', rowCount: 0, ticked: [], alreadyTicked: [], notFound: wanted, failed: [] };
  var seen = {}, ticked = [], alreadyTicked = [], failed = [];
  rows.forEach(function (row) {
    var name = (row.innerText || '').replace(/\s+/g, ' ').trim().split(' Plan:')[0].trim();
    seen[name] = true;
    if (wanted.indexOf(name) < 0) return;
    var inner = row.querySelector('td.tscheck .x-grid-checkcolumn-cell-inner');
    var span = row.querySelector('td.tscheck span.x-grid-checkcolumn');
    if (!inner || !span) { failed.push(name); return; }
    if (span.className.indexOf('x-grid-checkcolumn-checked') >= 0) { alreadyTicked.push(name); return; }
    inner.click();
    var after = row.querySelector('td.tscheck span.x-grid-checkcolumn');
    if (after && after.className.indexOf('x-grid-checkcolumn-checked') >= 0) ticked.push(name); else failed.push(name);
  });
  return { ok: true, rowCount: rows.length, ticked: ticked, alreadyTicked: alreadyTicked,
    notFound: wanted.filter(function (n) { return !seen[n]; }), failed: failed };
}"#;

/// Saves the plan's cells through OnePlan's own API (clears first, then hours), four at a
/// time, retrying a save OnePlan picked as a deadlock victim. Never submits. Then reloads the
/// page, and the init script ticks the filled rows and posts the end.
pub fn oneplan_fill(plan: &FillPlan) -> String {
    let cells = |cs: &[crate::oneplan::Cell]| {
        json!(
            cs.iter()
                .map(|c| json!({ "name": c.task_name, "date": c.date.to_string(), "body": c.body(&plan.class_id) }))
                .collect::<Vec<_>>()
        )
    };
    let (clears, fills, tick) = (cells(&plan.clears), cells(&plan.fills), json!(plan.tick));
    format!(
        r#"{ONEPLAN_HELPERS}const clears = {clears}, fills = {fills}, tick = {tick};
const save = async c => {{
  const body = JSON.stringify(c.body);
  for (let attempt = 0; ; attempt++) {{
    const r = await fetch('/api/ts/timesheet/lines', {{ method: 'POST', headers: H, credentials: 'include', body }});
    const t = await r.text();
    if (r.status === 500 && /deadlock/i.test(t) && attempt < 3) {{
      await new Promise(res => setTimeout(res, 200 * (attempt + 1) + Math.random() * 100));
      continue;
    }}
    if (r.status !== 200) throw new Error('Could not save ' + c.name + ' on ' + c.date + ': HTTP ' + r.status + ' ' + t.slice(0, 200));
    return;
  }}
}};
const run = async (cells, what) => {{
  for (let i = 0; i < cells.length; i += 4) {{
    await Promise.all(cells.slice(i, i + 4).map(save));
    progress(what + ' ' + Math.min(i + 4, cells.length) + ' of ' + cells.length);
  }}
}};
await run(clears, 'Clearing');
await run(fills, 'Writing');
const saved = {{ filled: fills.length, cleared: clears.length }};
progress('Saved. Reloading OnePlan to tick the rows');
sessionStorage.setItem('pabrica.tick', JSON.stringify({{ id: __id, names: tick, saved }}));
location.reload();
return KEEP_OPEN;"#
    )
}

/// Runs in every page pabrica's web view loads. On Outlook it remembers the bearer token
/// Outlook's own calls carry, inside the page only, so the read script can make the same
/// calls. On OnePlan, after a fill reloads the page, it ticks the filled rows and posts the end.
pub fn init_script() -> String {
    format!(
        r#"(() => {{
  if (window.top !== window) return;
  const h = location.hostname;
  if (/^outlook\.(office|office365)\.com$|^outlook\.cloud\.microsoft$/.test(h)) {{
    const ours = u => {{ try {{ return new URL(String(u), location.href).origin === location.origin; }} catch (e) {{ return false; }} }};
    const keep = v => {{ if (typeof v === 'string' && /^bearer /i.test(v)) window.__pabricaOwaAuth = v; }};
    const f = window.fetch;
    window.fetch = function (input, init) {{
      try {{
        const url = input && input.url ? input.url : input;
        const hs = (init && init.headers) || (input && input.headers);
        if (hs && ours(url)) keep(typeof hs.get === 'function' ? hs.get('authorization') : (hs.authorization || hs.Authorization));
      }} catch (e) {{}}
      return f.apply(this, arguments);
    }};
    const open = XMLHttpRequest.prototype.open, set = XMLHttpRequest.prototype.setRequestHeader;
    XMLHttpRequest.prototype.open = function (m, u) {{ this.__pabricaOurs = ours(u); return open.apply(this, arguments); }};
    XMLHttpRequest.prototype.setRequestHeader = function (k, v) {{
      if (this.__pabricaOurs && String(k).toLowerCase() === 'authorization') keep(v);
      return set.apply(this, arguments);
    }};
  }}
  if (/(^|\.)oneplan\.ai$/.test(h)) {{
    let job = null;
    try {{ job = JSON.parse(sessionStorage.getItem('pabrica.tick') || 'null'); }} catch (e) {{}}
    if (!job) return;
    sessionStorage.removeItem('pabrica.tick');
    const tick = {TICK_FN};
    const end = r => window.ipc.postMessage(JSON.stringify({{ kind: '{MESSAGE_KIND}', id: job.id, done: true, ok: true, result: Object.assign({{ tick: r }}, job.saved) }}));
    const tries = n => {{ const r = tick(job.names); if (r.ok || n <= 0) end(r); else setTimeout(() => tries(n - 1), 2000); }};
    const go = () => setTimeout(() => tries(10), 1000);
    if (document.readyState === 'complete') go(); else window.addEventListener('load', go);
  }}
}})();"#
    )
}

/// What the fill did, from its final message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FillOutcome {
    pub filled: usize,
    pub cleared: usize,
    pub ticked: usize,
    /// Set when some rows still need ticking by hand.
    pub tick_warning: Option<String>,
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the fill's final result: `{ filled, cleared, tick: { ok, ticked, ... } }`.
pub fn parse_fill(result: &Value) -> FillOutcome {
    let n = |k: &str| {
        result
            .get(k)
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    };
    let tick = result.get("tick").cloned().unwrap_or(Value::Null);
    let ok = tick.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let (ticked, already) = (names(&tick, "ticked"), names(&tick, "alreadyTicked"));
    let (not_found, failed) = (names(&tick, "notFound"), names(&tick, "failed"));
    let tick_warning = if !ok {
        let why = tick
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("grid not recognised");
        Some(format!(
            "Could not tick rows: {why}. Tick them yourself before submitting."
        ))
    } else {
        let mut problems = Vec::new();
        if !not_found.is_empty() {
            problems.push(format!("no row for {}", not_found.join(", ")));
        }
        if !failed.is_empty() {
            problems.push(format!("could not tick {}", failed.join(", ")));
        }
        (!problems.is_empty())
            .then(|| format!("Rows need ticking by hand: {}.", problems.join("; ")))
    };
    FillOutcome {
        filled: n("filled"),
        cleared: n("cleared"),
        ticked: ticked.len() + already.len(),
        tick_warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_and_done_messages_are_read() {
        let p = json!({ "kind": MESSAGE_KIND, "id": "a", "progress": "Reading" });
        assert_eq!(
            parse_event(&p),
            Some(ScriptEvent::Progress("Reading".into()))
        );
        let ok = json!({ "kind": MESSAGE_KIND, "id": "a", "done": true, "ok": true, "result": { "n": 1 } });
        assert_eq!(
            parse_event(&ok),
            Some(ScriptEvent::Done(Ok(json!({ "n": 1 }))))
        );
        let err = json!({ "done": true, "ok": false, "error": "HTTP 401" });
        assert_eq!(
            parse_event(&err),
            Some(ScriptEvent::Done(Err("HTTP 401".into())))
        );
        assert_eq!(parse_event(&json!({ "id": "a" })), None);
    }

    #[test]
    fn a_wrapped_script_carries_its_id_and_body() {
        let s = wrap("id-\"1", "return 1;");
        assert!(s.contains(r#"const __id = "id-\"1";"#), "{s}");
        assert!(s.contains("return 1;"));
        assert!(s.contains(MESSAGE_KIND));
    }

    #[test]
    fn the_scripts_carry_their_inputs_as_json() {
        let a: Timestamp = "2026-12-20T11:00:00Z".parse().unwrap();
        let b: Timestamp = "2026-12-27T11:00:00Z".parse().unwrap();
        let s = outlook_read(a, b);
        assert!(
            s.contains(r#"const start = "2026-12-20T11:00:00Z", end = "2026-12-27T11:00:00Z";"#)
        );
        let s = oneplan_read(&[jiff::civil::date(2026, 12, 21)]);
        assert!(s.contains(r#"const dates = ["2026-12-21"];"#));
        assert!(init_script().contains("pabrica.tick"));
    }

    #[test]
    fn a_fill_result_reports_rows_left_to_tick() {
        let r = json!({ "filled": 6, "cleared": 70, "tick": { "ok": true, "rowCount": 9,
            "ticked": ["Labour"], "alreadyTicked": ["General Admin"], "notFound": ["Leave"], "failed": [] } });
        let o = parse_fill(&r);
        assert_eq!((o.filled, o.cleared, o.ticked), (6, 70, 2));
        assert_eq!(
            o.tick_warning.as_deref(),
            Some("Rows need ticking by hand: no row for Leave.")
        );
        let none = parse_fill(
            &json!({ "filled": 1, "tick": { "ok": false, "error": "no timesheet rows found" } }),
        );
        assert!(
            none.tick_warning
                .unwrap()
                .contains("no timesheet rows found")
        );
        let clean = parse_fill(&json!({ "tick": { "ok": true, "ticked": ["A"] } }));
        assert_eq!(clean.tick_warning, None);
    }
}
