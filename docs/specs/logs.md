# Logs page

## What it does

The Logs page reads local log files, CloudWatch log groups and S3 log objects in one viewer. It brings the features of `C:\Dev\timburr`, the user's own egui log viewer, into pabrica, rebuilt in GPUI. timburr's README "What it does" is the checklist. timburr itself is never edited.

- **Open it** from the sidebar, `Alt+L`, `Space l` in vim style, or the palette.
- **Keys.** Every button shows its own.
  - **Anywhere on the page:** `Ctrl+O` open a file, `Ctrl+F` find, `F3` / `Shift+F3` next and previous hit, `Alt+R` regex, `Alt+X` match case, `Alt+A` all tabs, `Ctrl+G` jump to a time, `Alt+F` follow, `Ctrl+W` close the tab.
  - **CloudWatch panel:** `Alt+C` opens it, `Alt+E` next environment, `Alt+N` CloudWatch or S3, `Alt+M` Filter or Insights, `Ctrl+Enter` read.
  - **On the lines:** `R` recent files, `M` merge, `X` export what shows, `C` console, `W` wrap, `E` JSON, `S` time between lines, `Z` / `Shift+Z` time zones, `Shift+M` minimap, `T` timeline, `V` split, `1` to `4` side panes, `A` ask Claude, `]` / `[` next and previous tab, `D` / `U` ten lines down and up, as `Ctrl+D` and `Ctrl+U`.
  - **The line with the cursor:** `Enter` shows its detail, which follows the cursor. `Enter` again gives the detail the keys, so `J` / `K` scroll it. `Esc` goes back, and again closes it. `F` lists every value of the line: trace its request, or show only, hide or highlight the lines with that value. A line taller than the window scrolls to its end before the cursor goes on.
  - **Several lines:** `Shift+Down` and `Shift+Up` select more lines, as Shift and a click do, and `Ctrl+C` copies them.
  - **The right-click menu:** `Shift+F10`, and `g m` in vim style, open it for the line with the cursor.
  - **Lists beside the log:** the side panes, the log groups and the S3 folder have a cursor (`logs/rows.rs`), with the shared keys. `Enter` and `Space` do what a click does. On a trace line, bookmark or summary row, `Enter` also gives the log the keys and `Space` does not. `*` stars a group or saves the S3 place. `Esc` goes back to the log. `1` to `4` and `Alt+C` show a panel and give it the keys, and close it when pressed there. `Down` goes from a CloudWatch box to the list, and `/` goes back. `Tab` to a control that does not show scrolls the panel or the toolbar to it (`tab_scroll.rs`). Tests: `logs/keys_tests.rs`.
- **Switch it off** with `features.logs` (Settings → General). Off hides the page and its keys.
- **DevOps > Logs is separate.** The DevOps page keeps its own Logs view, which searches the environment's log groups. It does not open this page.

## Open a log

1. Press **Open…** (`Ctrl+O`) and pick one or more files, or pick one under **Recent**.
2. A live file with rotated parts beside it (`app.log.1`, `app.log.2.gz`) opens as one tab: the parts are joined, oldest first, into a scratch file. A lone `.gz` is unpacked the same way.
3. Each log is a tab. `Ctrl+W` or a middle click closes it; `Ctrl+PgDn` and `Ctrl+PgUp` switch.

## Read CloudWatch

1. Press **CloudWatch** (`Alt+C`). The keys go to the panel's first box, and so they do after `Alt+N`. The panel lists the DevOps environments that have an AWS profile or log groups.
2. Pick an environment. Its log groups load through `devops.log_groups` (DescribeLogGroups), starred first, then by name.
3. Click ☆ to star a group. Stars are saved per environment in `devops.log_stars`. A region target (`integration/US`) uses its environment's stars.
4. Tick the groups to read. With none ticked, the starred groups are read; with no stars, the environment's configured `log_groups`.
5. Set the range, a filter, and **Filter** or **Insights**, then press **Read** (or Enter).

The lines become a scratch file (`<time> [group] message`, ISO 8601 UTC) opened as a tab, so every viewer feature works on them. Each read goes into **Recent**. An entry says when its environment has another profile now. Picking an S3 entry ticks its objects again. If none of them is there any more, Read refuses until you tick others or list the folder again.

### Set the range

The range box takes what the DevOps dashboards' time picker takes. Times are read in the zone the page shows (**UTC** or **Local**).

| Type | Reads |
|---|---|
| `60` | The last 60 minutes. |
| `45m`, `6h`, `3d` | The last 45 minutes, 6 hours or 3 days. |
| `2026-12-22 09:00 to 12:30` | That span. The end may be a time on the same day, or `now`. |

The calendar button next to the box offers Grafana's presets (last 5 minutes to last 30 days). `logs.set_view` with `end` fills the box in as a span.

## Read logs from S3

CloudWatch exports and CloudFront access logs sit in S3, gzipped. Press **S3** at the top of the cloud panel to read them.

1. Pick an environment. Its AWS profile and region sign the calls. An environment with no profile makes no S3 calls. A bucket in another region works too: S3 names its region, and pabrica asks again there and remembers it until it closes.
2. Type `bucket/prefix` (such as `doors-logs/cloudfront/`) and press Enter. One folder level is listed through `logs.s3_list`: sub-folders first, then objects, newest first.
3. Click a folder to go in, or **↑ ..** to go up. Click ☆ to save the place for the environment; saved places show as buttons. They are kept in `devops.s3_logs`.
4. To list only some dates, type a range in the second box (`1d`, `09:00 to 12:30`). Blank lists every date. It matches each object's last-changed time.
5. Tick objects, or tick none to take every object listed. Press **Read**.

`logs.s3_read` fetches the objects (8 at a time), unpacks gzip, and joins them in key order. A read takes at most 200 objects and 256 MB unpacked. The text opens as a tab. CloudFront logs read as W3C: the `#Fields:` header names the columns, the date and time columns make the timestamp, and the status sets the level (5xx error, 4xx warning). CloudWatch exports read as ISO 8601.

## Go back to the AWS console

A tab read from the cloud shows **AWS console** on the toolbar.

- **CloudWatch read:** opens Logs Insights with the same groups, the time range (in UTC), and a query for the filter.
- **S3 read:** opens the object in the S3 console, or the folder when several objects were read.

The link opens in your browser through the app's link helper.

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

The boxes for find, time, alert, bookmarks, CloudWatch and S3 have their name inside, so you still see it once the box is filled (`form_frame::named_box`, test `a_filled_box_still_shows_its_name_at_both_sizes`).

Settings (wrap, JSON, gap, zones, minimap, timeline, alert, recent files and reads, saved filter sets) are in `<config>/logs/settings.json`.

## Ask Claude drives the page

The chat may call `logs.set_view` with any of `env`, `groups`, `minutes`, `end`, `filter`, `mode`, `find` and `trace`. The window goes to the Logs page, fills the CloudWatch panel in, reads at once (unless `fill_only`), and says "Set by Ask Claude" in the status bar. A field left out keeps what the page has.

- **Access.** `logs.set_view`, `logs.s3_list`, `logs.s3_read` and `devops.log_groups` are `Read`: they only read AWS and change what the window shows. The chat runs them without a card.
- **Switched off.** With `features.logs` off, the engine refuses `logs.set_view`, `logs.s3_list` and `logs.s3_read`.

## Ask Claude what a log says

The Summary panel counts sentences on its own, at once. **Ask Claude** on that panel asks Claude as well.

1. The page takes the lines the filters show. When there are more than 300, it takes the first 150 and the last 150.
2. Each line is cut to 400 characters and scrubbed by the action-log scrubber (`scrub_text`): tokens, keys, and the values of fields named like `password` or `api_key` become `(hidden)`. The question stays under 24,000 characters.
3. The local sentence counts go with it, when they are ready.
4. A new chat opens with the question. It asks Claude to only read and change nothing; a new chat has writes off.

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

- **Saving a cloud read** other than by Export.
- **A text minimap.** The minimap draws density bars, not shrunken text.

## Status

- 2026-12-22: the engine copy, with timburr-core's tests passing.
- 2026-12-22: the view layer, `devops.log_groups` with stars, `logs.set_view`, and the Logs page.
- 2026-12-22: S3 sources (`logs.s3_list`, `logs.s3_read`, `aws-sdk-s3`, demo bucket), CloudFront joined-file test, the AWS console link, ranges as in the dashboards' picker, Ask Claude on the Summary panel, and the `features.logs` engine gate.
- 2026-12-23: a file that cannot open (from `logs.set_view`, a chat or Recent) shows its error in the status, and only a file that opened goes under Recent. Test: `a_file_that_does_not_exist_shows_its_error_and_stays_out_of_recent`.
- 2026-12-23: the CloudWatch and S3 panel stands beside the toolbar, so its list keeps at least five rows in a 1100 x 600 window. In a window lower than 720 px the toolbar shows two rows and scrolls, with a scrollbar that always shows (2026-12-24), and a panel that is still too tall scrolls too. Opening the panel puts the keys in its first box, and closing it gives them back to the page. Test: `the_logs_lists_keep_five_rows_and_the_keys_go_to_the_first_box`.
- 2026-12-23: a long path under Recent is cut in the middle, so the file name shows. The filter still matches the whole path. Test: `a_long_path_is_cut_in_the_middle_and_keeps_its_file_name`.
- 2026-12-23: a find hit takes its own text colour, so it can be read on a red error line. Test: `a_find_hit_does_not_keep_the_red_of_an_error_line`.
