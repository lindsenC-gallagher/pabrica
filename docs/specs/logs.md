# Logs page

## What it does

The Logs page reads local log files and CloudWatch log groups in one viewer. It brings the features of `C:\Dev\timburr`, the user's own egui log viewer, into pabrica, rebuilt in GPUI. timburr's README "What it does" is the checklist. timburr itself is never edited.

- **Open it** from the sidebar, `Alt+L`, `Space l` in vim style, or the palette.
- **Switch it off** with `features.logs` (Settings → General). Off hides the page and its keys.
- **DevOps keeps a link.** The DevOps menu's Logs entry, and `Ctrl+2` on the DevOps page, open this page while it is on. With it off they open the old DevOps Logs view.

## Open a log

1. Press **Open…** (`Ctrl+O`) and pick one or more files, or pick one under **Recent**.
2. A live file with rotated parts beside it (`app.log.1`, `app.log.2.gz`) opens as one tab: the parts are joined, oldest first, into a scratch file. A lone `.gz` is unpacked the same way.
3. Each log is a tab. `Ctrl+W` closes it; `Ctrl+PgDn` and `Ctrl+PgUp` switch.

## Read CloudWatch

1. Press **CloudWatch** (`Alt+C`). The panel lists the DevOps environments that have an AWS profile or log groups.
2. Pick an environment. Its log groups load through `devops.log_groups` (DescribeLogGroups), starred first, then by name.
3. Click ☆ to star a group. Stars are saved per environment in `devops.log_stars`. A region target (`integration/US`) uses its environment's stars.
4. Tick the groups to read. With none ticked, the starred groups are read; with no stars, the environment's configured `log_groups`.
5. Set the minutes to look back, a filter, and **Filter** or **Insights**, then press **Read** (or Enter).

The lines become a scratch file (`<time> [group] message`, ISO 8601 UTC) opened as a tab, so every viewer feature works on them. Each read goes into **Recent**.

## The viewer

| Feature | How |
|---|---|
| **Format and colours** | Found from the first lines: Cardax, ISO 8601, JSON lines, syslog, logcat, Python, W3C, and user formats in `<config>/logs/formats.json`. Time, level, logger, thread and message are coloured. |
| **Find** | `Ctrl+F`. Regex and match case. `F3` and `Shift+F3` step. **All tabs** searches every tab and shows each count. |
| **Filters** | Show, Hide and Highlight rules on the line, level, logger, thread, message or a JSON field. The first Show or Hide that matches decides. Saved sets keep a list of rules by name. |
| **Right-click a value** | Show only, hide or highlight that field value or word; find it; trace it; bookmark the line; open the detail pane; copy the line. |
| **Jump to time** | `Ctrl+G`. Takes `09:15`, `2026-12-22 09:15`, `-1h` or `now`. |
| **Time since the previous line** | **Gap** adds a column. |
| **Wrap, JSON** | **Wrap** wraps long lines. **JSON** expands a JSON line into one row per field. |
| **Bookmarks** | `Ctrl+B` marks the selected line with the tag typed in the Bookmarks panel. `F2` and `Shift+F2` step. Saved in `<config>/logs/bookmarks.json`. |
| **Detail pane** | Shows the selected line pretty-printed, selectable. `Esc` closes it. |
| **Minimap** | The whole file down the right: errors red, warnings amber, find hits blue, the view as a box. Click or drag to move. |
| **Timeline** | "When things happened": a bar chart of lines over time, coloured by level. Click a bar to jump there. |
| **Time zones** | Show times in **UTC** or **Local**. **File** says how a time with no zone is read. Hover a time to see it in the other zone. |
| **Follow** | `Alt+F` tails a growing file. When a new line matches the alert text, the tab shows ▲ and a count. |
| **Merge** | **Merge open** puts every open log into one timeline in a new tab. |
| **Export** | **Export…** writes the lines the filters show to a file you pick. |
| **Trace** | Right-click an id, or type one in the Trace panel. Every open log is searched for it, then for ids found beside it, up to five rounds. A waterfall shows each hop by time; click to jump. |
| **Split** | **Split** shows the next tab beside this one. The right side follows the left side's time. |
| **Summary** | "What this log says": the most common sentences, with numbers and ids blanked, and their counts. **only** and **hide** add a rule. |

Settings (wrap, JSON, gap, zones, minimap, timeline, alert, recent files and reads, saved filter sets) are in `<config>/logs/settings.json`.

## Ask Claude drives the page

The chat may call `logs.set_view` with any of `env`, `groups`, `minutes`, `end`, `filter`, `mode`, `find` and `trace`. The window goes to the Logs page, fills the CloudWatch panel in, reads at once (unless `fill_only`), and says "Set by Ask Claude" in the status bar. A field left out keeps what the page has.

- **Access.** `logs.set_view` and `devops.log_groups` are `Read`: they only read AWS and change what the window shows. The chat runs them without a card.
- **Summary.** The Summary panel counts sentences locally. Ask Claude about a log by opening the chat on the page: it does not read the open file yet.

## The engine (crate `pabrica-logs`)

The engine is a copy of `timburr-core`, taken on 2026-12-22 from timburr commit `0820e56`. pabrica owns it from here on, so changes go into `pabrica-logs` and are not sent back.

| Module | What it does |
|---|---|
| **`lib.rs`, `index.rs`, `seek.rs`** | Opens a file memory-mapped and read only, and indexes its lines in parallel. |
| **`parse.rs`, `custom.rs`, `w3c.rs`** | Finds the format and splits each line into time, level, logger, thread and message. |
| **`search.rs`, `filter.rs`** | Parallel search and the filters. |
| **`concat.rs`, `merge.rs`** | Joins rotated and gzipped parts, and merges several logs into one timeline. |
| **`trace.rs`** | Follows a request across logs by its correlation ids. |
| **`when.rs`, `histogram.rs`, `minimap.rs`** | Jump to a time, the timeline, and the minimap. |
| **`pretty.rs`, `wrap.rs`** | Expands JSON and wraps long lines. |
| **`tail.rs`** | Follows a growing file. |
| **`cluster.rs`** | Groups similar lines for the summary. |
| **`view/`** | The page's state without any drawing: the document (rows, wrap, search, filter, tail), bookmarks, settings, export, merge, join, trace and summary jobs. Copied from timburr-app with egui taken out. |

The UI is in `crates/pabrica-ui/src/logs/`. It draws only the rows on screen and keeps its own row cursor, so a file of millions of lines scrolls as fast as a small one.

### Changes from timburr-core

- **Edition 2021 is kept**, so the copy builds without edits.
- **chrono, regex, serde and serde_json** come from the workspace.
- **The `timburr-bench` binary** was left out.

## Not built yet

- **S3** as a source.
- **Claude reading the open log** for the summary: the panel counts sentences, but the chat does not see the file.
- **Saving a CloudWatch read** other than by Export.
- **A text minimap.** The minimap draws density bars, not shrunken text.

## Status

- 2026-12-22: the engine copy, with timburr-core's tests passing.
- 2026-12-22: the view layer, `devops.log_groups` with stars, `logs.set_view`, and the Logs page.
