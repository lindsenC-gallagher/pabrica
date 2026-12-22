//! What a log view needs beyond the engine: one open file with its search, filters, wrap and
//! minimap, plus the background jobs (export, merge, join, trace, summary, timeline) and bookmarks.
//! Copied from timburr-app's GUI-free modules (2026-12-22) and owned here from then on.

pub mod bookmarks;
pub mod clusters;
pub mod document;
pub mod export;
pub mod formats;
pub mod histogram;
pub mod join;
pub mod merge_files;
pub mod scratch;
pub mod settings;
pub mod tracer;
