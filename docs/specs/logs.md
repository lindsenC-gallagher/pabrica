# Logs page

## What it does

A top-level Logs page for every kind of log: local files, rotated and gzipped parts, S3 and CloudWatch. It brings the features of `C:\Dev\timburr`, the user's own egui log viewer, into pabrica, rebuilt in GPUI. timburr's README "What it does" is the checklist. timburr itself is never edited.

## The engine (crate `pabrica-logs`)

The engine is a copy of `timburr-core`, taken on 2026-12-22 from timburr commit `0820e56`. pabrica owns it from here on, so changes go into `pabrica-logs` and are not sent back.

| Module | What it does |
|---|---|
| **`lib.rs`, `index.rs`, `seek.rs`** | Opens a file memory-mapped and read only, and indexes its lines in parallel. |
| **`parse.rs`, `custom.rs`, `w3c.rs`** | Finds the format and splits each line into time, level, logger, thread and message. Covers the Cardax server format, ISO 8601, JSON lines, syslog, logcat, Python, W3C and user formats by regex. |
| **`search.rs`, `filter.rs`** | Parallel search and the filters. |
| **`concat.rs`, `merge.rs`** | Joins rotated and gzipped parts, and merges several logs into one timeline. |
| **`trace.rs`** | Follows a request across logs by its correlation ids. |
| **`when.rs`, `histogram.rs`, `minimap.rs`** | Jump to a time, the "when things happened" timeline, and the minimap. |
| **`pretty.rs`, `wrap.rs`** | Expands JSON and wraps long lines. |
| **`tail.rs`** | Follows a growing file. |
| **`cluster.rs`** | Groups similar lines for the "what this log says" summary. |

### Changes from timburr-core

- **Edition 2021 is kept**, so the copy builds without edits. Move it to 2024 when the code is next worked on.
- **chrono, regex, serde and serde_json** come from the workspace. The rest keep timburr's versions, all already in pabrica's lock file.
- **The `timburr-bench` binary** was left out.

## Not built yet

- **The page:** the sidebar menu (Logs moves out of DevOps), tabs, filters, the minimap, the timeline and the rest of timburr's UI in GPUI.
- **Sources:** CloudWatch through the DevOps environments, and S3.
- **Ask Claude drives the view** (see `docs/plans/later.md`).

## Status

Done (2026-12-22): the engine copy, with timburr-core's 384 tests passing and no clippy warnings.
