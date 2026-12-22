//! One open log file, with everything the view needs to show it.
//!
//! A tab is a `Document`. Search and filtering both scan the whole file, so both
//! run on background threads and the UI polls them.

use rayon::prelude::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::concat::PartHeader;
use crate::filter::{self, CompiledRuleSet, Decision, RuleSet, Target};
use crate::minimap::{self, Bucket, MinimapConfig, Sample};
use crate::parse::{self, LogFormat};
use crate::pretty;
use crate::tail::Tailer;
use crate::wrap::{self, WrapIndex};
use crate::{LogFile, MatchKind, Matcher, SearchProgress, SearchResult};

/// Lines gathered per pass when copying a selection, so a whole-file copy never
/// builds one giant list of line pointers.
const COPY_CHUNK: usize = 8_192;

/// Lines handed to one parallel task when scanning for filter matches.
const FILTER_CHUNK: usize = 32_768;

/// Lines sampled to work out a file's format.
const FORMAT_SAMPLE_LINES: usize = 32;

/// How many lines a still-Plain file keeps re-checking its format over. Capped
/// so a genuinely plain log stops re-sampling on every poll.
const FORMAT_RETRY_LINES: usize = 256;

/// Background search over the whole file.
pub struct Search {
    pub query: String,
    pub kind: MatchKind,
    pub matcher: Option<Arc<Matcher>>,
    pub matches: Arc<Vec<u32>>,
    pub current: usize,
    pub micros: u64,
    pub running: bool,
    pub error: Option<String>,
    /// Set when the search started before indexing finished, so it only covered
    /// the lines known at the time and has to be run again.
    stale_index: bool,
    cancel: Arc<AtomicBool>,
    progress: Arc<SearchProgress>,
    rx: Option<Receiver<SearchResult>>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            query: String::new(),
            kind: MatchKind::LiteralNoCase,
            matcher: None,
            matches: Arc::new(Vec::new()),
            current: 0,
            micros: 0,
            running: false,
            error: None,
            stale_index: false,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(SearchProgress::default()),
            rx: None,
        }
    }
}

impl Search {
    pub fn fraction(&self) -> f32 {
        self.progress.fraction()
    }

    pub fn clear(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.matcher = None;
        self.matches = Arc::new(Vec::new());
        self.current = 0;
        self.micros = 0;
        self.running = false;
        self.error = None;
        self.stale_index = false;
        self.rx = None;
    }
}

/// Result of applying the rule set across the whole file.
#[derive(Default)]
pub struct Filter {
    pub compiled: Option<Arc<CompiledRuleSet>>,
    /// Rules being typed in the dialog, used to preview highlights on screen
    /// before the user commits them.
    pub preview: Option<Arc<CompiledRuleSet>>,
    /// Line numbers that survive the rules. None means every line is shown.
    pub visible: Option<Arc<Vec<u32>>>,
    pub running: bool,
    pub error: Option<String>,
    pub micros: u64,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicUsize>,
    total: usize,
    rx: Option<Receiver<(Vec<u32>, u64)>>,
}

impl Filter {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        self.done.load(Ordering::Relaxed) as f32 / self.total as f32
    }
}

/// Wrapping state for one document.
///
/// With wrap on, one file line can occupy several display rows, so the view
/// needs an index mapping rows back to lines. Building it reads every line, so
/// it runs in the background and is rebuilt only when the width or the set of
/// visible lines actually changes.
pub struct Wrap {
    pub enabled: bool,
    /// Expand the JSON in a line over one row per field. Shares the wrap index,
    /// because both turn one file line into several display rows.
    pub json: bool,
    pub index: WrapIndex,
    pub running: bool,
    /// What the current index was built from: rows, columns, filter identity,
    /// and which of the two row modes were on.
    key: (usize, usize, usize, bool, bool),
    rx: Option<Receiver<WrapIndex>>,
}

impl Default for Wrap {
    fn default() -> Self {
        Self {
            enabled: false,
            json: false,
            index: WrapIndex::identity(0),
            running: false,
            key: (usize::MAX, usize::MAX, usize::MAX, false, false),
            rx: None,
        }
    }
}

impl Wrap {
    /// Whether a file line can take more than one display row, which is what
    /// decides between the index and plain line numbering.
    pub fn multi_row(&self) -> bool {
        self.enabled || self.json
    }
}

/// Minimap buckets, rebuilt in the background when what they show changes.
#[derive(Default)]
pub struct MinimapCache {
    pub buckets: Vec<Bucket>,
    pub running: bool,
    /// Buckets asked for. A file with fewer lines than this gets fewer buckets,
    /// and the widget needs both numbers to know how much of the strip to fill.
    pub requested: usize,
    /// Inputs the current buckets were built from, so work is not repeated.
    key: Option<MinimapKey>,
    rx: Option<Receiver<Vec<Bucket>>>,
}

/// Line count, widget height, search and rules. Anything that changes what the strip shows.
type MinimapKey = (usize, usize, usize, usize);

/// Part of one line, picked out by dragging across it.
///
/// Held in characters rather than bytes, because that is what the view works in:
/// the log font is monospace, so a column is a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSpan {
    pub line: usize,
    /// Where the drag began, which may be after `head`.
    pub anchor: usize,
    /// Where the pointer is now.
    pub head: usize,
}

impl TextSpan {
    /// The span in reading order, as a half-open range of characters.
    pub fn range(&self) -> std::ops::Range<usize> {
        if self.anchor <= self.head {
            self.anchor..self.head
        } else {
            self.head..self.anchor
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

pub struct Document {
    pub log: Arc<LogFile>,
    pub path: PathBuf,
    pub title: String,
    pub format: LogFormat,
    pub minimap: MinimapCache,
    pub wrap: Wrap,

    /// First row of the view, in display rows rather than file lines.
    pub top_row: usize,
    pub selected_line: Option<usize>,
    /// Characters picked out inside one line by dragging across them. Kept apart
    /// from the line selection, which is what Ctrl+A and shift-click work on.
    pub text_selection: Option<TextSpan>,
    /// Fixed end of a multi-line selection. `selected_line` is the end that
    /// moves, so a shift-click or Ctrl+A only has to set one of the two.
    pub selection_anchor: Option<usize>,
    pub scroll_to_row: Option<usize>,
    pub rows_on_screen: usize,

    pub search: Search,
    pub rules: RuleSet,
    pub filter: Filter,

    /// Set when this tab is a joined set of files: where each part begins.
    parts: Vec<PartHeader>,
    /// `parts` resolved to line numbers, once indexing reached those offsets.
    part_lines: Vec<usize>,

    /// Set when this tab came from CloudWatch: the read that produced it, kept
    /// so a bookmark or a menu can name the log group rather than the scratch
    /// file the events landed in.
    pub cloudwatch: Option<super::bookmarks::RecentFetch>,

    /// Set when this tab is a joined rotated set: the live file the set was
    /// built from. That is the path worth remembering, because the joined copy
    /// is scrap by the next launch while the log it stands for is not.
    pub joined_from: Option<PathBuf>,

    pub tailer: Option<Tailer>,
    pub follow_tail: bool,
    /// Why following stopped on its own, for the status bar to report.
    pub tail_error: Option<String>,
    pub detail_line: Option<usize>,

    /// Set when the file grew, so the view can re-run the filter.
    last_line_count: usize,

    /// Lines arriving while tailing that matched the alert pattern, and the
    /// first of them. Cleared when the user looks at the tab.
    pub alert_hits: usize,
    pub alert_line: Option<usize>,
}

impl Document {
    pub fn open(path: &Path, rules: RuleSet) -> std::io::Result<Self> {
        let log = Arc::new(LogFile::open(path)?);
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());

        // Detect the format from the first lines, once indexing has produced some.
        let deadline = Instant::now() + Duration::from_millis(400);
        while log.line_count() < FORMAT_SAMPLE_LINES
            && !log.indexing_done()
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        let sample = log.lines(0, FORMAT_SAMPLE_LINES);
        let format = parse::detect_format(&sample);

        let mut doc = Self {
            log,
            path: path.to_path_buf(),
            title,
            format,
            minimap: MinimapCache::default(),
            wrap: Wrap::default(),
            top_row: 0,
            selected_line: None,
            text_selection: None,
            selection_anchor: None,
            scroll_to_row: Some(0),
            rows_on_screen: 40,
            search: Search::default(),
            rules,
            filter: Filter::default(),
            parts: Vec::new(),
            part_lines: Vec::new(),
            cloudwatch: None,
            joined_from: None,
            tailer: None,
            follow_tail: false,
            tail_error: None,
            detail_line: None,
            last_line_count: 0,
            alert_hits: 0,
            alert_line: None,
        };
        doc.apply_rules();
        Ok(doc)
    }

    /// Marks this tab as a joined set, so the view can divide the parts up.
    pub fn set_parts(&mut self, parts: Vec<PartHeader>) {
        self.parts = parts;
        self.part_lines.clear();
        self.resolve_parts();
    }

    /// Turns the part offsets into line numbers. Indexing runs behind the UI, so
    /// an offset it has not reached yet is retried on a later frame.
    pub fn resolve_parts(&mut self) {
        if self.part_lines.len() == self.parts.len() {
            return;
        }
        while self.part_lines.len() < self.parts.len() {
            let byte = self.parts[self.part_lines.len()].byte;
            match self.log.line_at_byte(byte) {
                Some(line) => self.part_lines.push(line),
                None => break,
            }
        }
    }

    /// The file a joined part came from, when `line` is that part's header line.
    pub fn part_at_line(&self, line: usize) -> Option<&PartHeader> {
        let at = self.part_lines.binary_search(&line).ok()?;
        self.parts.get(at)
    }

    /// Lines on display before wrapping, which is the line count unless a
    /// filter is active.
    pub fn visible_lines(&self) -> usize {
        match &self.filter.visible {
            Some(v) => v.len(),
            None => self.log.line_count(),
        }
    }

    /// Rows on display. With wrapping or JSON expansion on, one line occupies
    /// several of them.
    pub fn row_count(&self) -> usize {
        if self.wrap.multi_row() {
            self.wrap.index.total_rows() as usize
        } else {
            self.visible_lines()
        }
    }

    /// Nth visible line, before wrapping, as a file line number.
    fn nth_visible(&self, n: usize) -> Option<usize> {
        match &self.filter.visible {
            Some(v) => v.get(n).map(|x| *x as usize),
            None => (n < self.log.line_count()).then_some(n),
        }
    }

    /// File line behind a display row.
    pub fn line_of_row(&self, row: usize) -> Option<usize> {
        if self.wrap.multi_row() {
            let (nth, _) = self.wrap.index.row_to_line(row as u64)?;
            self.nth_visible(nth)
        } else {
            self.nth_visible(row)
        }
    }

    /// Display row showing a file line, or the nearest row after it.
    pub fn row_of_line(&self, line: usize) -> usize {
        let nth = match &self.filter.visible {
            Some(v) => v.partition_point(|n| (*n as usize) < line),
            None => line,
        };
        if self.wrap.multi_row() {
            // A line past a still-building index belongs at the end, not the start.
            self.wrap
                .index
                .line_to_row(nth)
                .unwrap_or_else(|| self.wrap.index.total_rows()) as usize
        } else {
            nth
        }
    }

    // --- wrapping -------------------------------------------------------

    /// Rebuilds the wrap index when the width or the visible lines changed.
    /// `cols` is how many characters fit across the view.
    pub fn refresh_wrap(&mut self, cols: usize) {
        if let Some(rx) = &self.wrap.rx {
            if let Ok(index) = rx.try_recv() {
                self.wrap.index = index;
                self.wrap.running = false;
                self.wrap.rx = None;
            }
        }
        if !self.wrap.multi_row() || self.wrap.running || cols == 0 {
            return;
        }

        let lines = self.visible_lines();
        let filter_id = self
            .filter
            .visible
            .as_ref()
            .map_or(0, |v| Arc::as_ptr(v) as *const u8 as usize);
        let key = (lines, cols, filter_id, self.wrap.enabled, self.wrap.json);
        if key == self.wrap.key {
            return;
        }
        self.wrap.key = key;
        self.wrap.running = true;

        let (tx, rx) = channel();
        let log = self.log.clone();
        let visible = self.filter.visible.clone();
        let (wrapping, json) = (self.wrap.enabled, self.wrap.json);
        std::thread::spawn(move || {
            let index = WrapIndex::build(lines, cols, |nth| {
                let line = match &visible {
                    Some(v) => match v.get(nth) {
                        Some(n) => *n as usize,
                        None => return 1,
                    },
                    None => nth,
                };
                match log.lines(line, 1).first() {
                    Some(text) => rows_for(text, cols, wrapping, json),
                    None => 1,
                }
            });
            let _ = tx.send(index);
        });
        self.wrap.rx = Some(rx);
    }

    /// Turns wrapping on or off, keeping the view roughly where it was.
    pub fn set_wrap(&mut self, on: bool) {
        if self.wrap.enabled != on {
            self.wrap.enabled = on;
            self.reset_rows();
        }
    }

    /// Turns JSON expansion on or off, keeping the view roughly where it was.
    pub fn set_expand_json(&mut self, on: bool) {
        if self.wrap.json != on {
            self.wrap.json = on;
            self.reset_rows();
        }
    }

    /// Drops the row index after a mode change and holds the view on the line
    /// it was showing, because every row number just moved.
    fn reset_rows(&mut self) {
        let line = self.line_of_row(self.top_row).unwrap_or(0);
        if !self.wrap.multi_row() {
            self.wrap.index = WrapIndex::identity(0);
        }
        self.wrap.key = (usize::MAX, usize::MAX, usize::MAX, false, false);
        self.scroll_to_line(line);
    }

    /// The rows in `range`, as (file line, segment index, full line text).
    /// With wrap off every row is segment 0 of its line.
    pub fn wrapped_rows(&self, start: usize, count: usize) -> Vec<(usize, u32, &str)> {
        if !self.wrap.multi_row() {
            let (numbers, texts) = self.rows(start, count);
            return numbers
                .into_iter()
                .zip(texts)
                .map(|(n, t)| (n, 0, t))
                .collect();
        }

        let end = (start + count).min(self.row_count());
        let mut out = Vec::with_capacity(end.saturating_sub(start));
        for row in start..end {
            let Some((nth, segment)) = self.wrap.index.row_to_line(row as u64) else {
                continue;
            };
            let Some(line) = self.nth_visible(nth) else {
                continue;
            };
            // One line at a time, because consecutive rows often share a line.
            if let Some(text) = self.log.lines(line, 1).into_iter().next() {
                out.push((line, segment, text));
            }
        }
        out
    }

    /// Text of the rows in `range`, paired with their file line numbers.
    pub fn rows(&self, start: usize, count: usize) -> (Vec<usize>, Vec<&str>) {
        match &self.filter.visible {
            Some(v) => {
                let end = (start + count).min(v.len());
                if start >= end {
                    return (Vec::new(), Vec::new());
                }
                let nums = &v[start..end];
                let texts = self.log.lines_at(nums);
                (nums.iter().map(|n| *n as usize).collect(), texts)
            }
            None => {
                let texts = self.log.lines(start, count);
                ((start..start + texts.len()).collect(), texts)
            }
        }
    }

    /// The selected file lines, first and last, both inclusive.
    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let line = self.selected_line?;
        let anchor = self.selection_anchor.unwrap_or(line);
        Some((line.min(anchor), line.max(anchor)))
    }

    /// Selects every line the view is showing, which a filter may have narrowed.
    pub fn select_all(&mut self) {
        let last = match &self.filter.visible {
            Some(v) => v.last().map(|n| *n as usize),
            None => self.log.line_count().checked_sub(1),
        };
        let Some(last) = last else { return };
        let first = match &self.filter.visible {
            Some(v) => v.first().map_or(0, |n| *n as usize),
            None => 0,
        };
        self.selection_anchor = Some(first);
        self.selected_line = Some(last);
    }

    /// Text of the visible lines from `first` to `last`, both file line numbers,
    /// and whether the cap cut it short. Hidden lines are left out, so what comes
    /// back is what the view is showing.
    pub fn selected_text(&self, first: usize, last: usize, cap: usize) -> (String, bool) {
        let (start, end) = match &self.filter.visible {
            Some(v) => (
                v.partition_point(|n| (*n as usize) < first),
                v.partition_point(|n| (*n as usize) <= last),
            ),
            None => {
                let count = self.log.line_count();
                (first.min(count), last.saturating_add(1).min(count))
            }
        };

        let mut out = String::new();
        let mut at = start;
        while at < end {
            let (_, texts) = self.rows(at, COPY_CHUNK.min(end - at));
            if texts.is_empty() {
                break;
            }
            at += texts.len();
            for text in texts {
                if out.len() + text.len() > cap {
                    return (out, true);
                }
                out.push_str(text);
                out.push('\n');
            }
        }
        (out, false)
    }

    pub fn line_text(&self, line: usize) -> Option<&str> {
        self.log.lines(line, 1).into_iter().next()
    }

    /// The characters dragged out of a line, when any are.
    ///
    /// Taken from the file rather than from what was drawn, so a timestamp shown
    /// in another zone copies as the line actually holds it.
    pub fn dragged_out_text(&self) -> Option<String> {
        let span = self.text_selection.filter(|s| !s.is_empty())?;
        let text = self.line_text(span.line)?;
        let range = span.range();
        let mut chars = text.char_indices().skip(range.start);
        let from = chars.next().map(|(i, _)| i)?;
        let to = text
            .char_indices()
            .nth(range.end)
            .map_or(text.len(), |(i, _)| i);
        text.get(from..to).map(str::to_string)
    }

    /// Highlights to paint on a line: committed rules, or the dialog preview.
    pub fn decide(&self, line: &str) -> Decision {
        let rules = self
            .filter
            .preview
            .as_ref()
            .or(self.filter.compiled.as_ref());
        match rules {
            Some(r) => r.decide(line),
            None => Decision {
                visible: true,
                highlights: Vec::new(),
            },
        }
    }

    // --- search ---------------------------------------------------------

    pub fn start_search(&mut self, query: &str, kind: MatchKind) {
        self.search.query = query.to_string();
        self.search.kind = kind;
        if query.is_empty() {
            self.search.clear();
            return;
        }
        let matcher = match Matcher::new(query, kind) {
            Ok(m) => Arc::new(m),
            Err(e) => {
                self.search.error = Some(e);
                return;
            }
        };
        self.search.error = None;
        self.search.cancel.store(true, Ordering::Relaxed);
        self.search.cancel = Arc::new(AtomicBool::new(false));
        self.search.progress = Arc::new(SearchProgress::default());

        let (tx, rx) = channel();
        let (log, cancel, progress, m) = (
            self.log.clone(),
            self.search.cancel.clone(),
            self.search.progress.clone(),
            matcher.clone(),
        );
        std::thread::spawn(move || {
            let _ = tx.send(log.search(&m, &cancel, &progress));
        });

        // Only the lines indexed right now get scanned, so remember to redo it.
        self.search.stale_index = !self.log.indexing_done();
        self.search.matcher = Some(matcher);
        self.search.rx = Some(rx);
        self.search.running = true;
        self.search.current = 0;
    }

    /// True when a search finished this frame.
    pub fn poll_search(&mut self) -> bool {
        let Some(rx) = &self.search.rx else {
            return false;
        };
        let Ok(result) = rx.try_recv() else {
            return false;
        };
        self.search.rx = None;
        self.search.running = false;
        if result.cancelled {
            return false;
        }
        self.search.micros = result.micros;
        self.search.matches = Arc::new(result.lines);
        self.search.current = 0;
        // That run only covered the lines indexed when it started. Now that every
        // line start is known, run it again so the hits cover the whole file.
        if self.search.stale_index && self.log.indexing_done() {
            self.search.stale_index = false;
            let (query, kind) = (self.search.query.clone(), self.search.kind);
            self.start_search(&query, kind);
        }
        true
    }

    /// Hits the current rules would actually show. Search covers the whole file
    /// and F3 skips what the filter hides, so a count of every hit would promise
    /// more than stepping can reach.
    pub fn visible_matches(&self) -> usize {
        match &self.filter.visible {
            Some(_) => self
                .search
                .matches
                .iter()
                .filter(|n| self.shows_line(**n as usize))
                .count(),
            None => self.search.matches.len(),
        }
    }

    /// True when the current rules would show this file line.
    fn shows_line(&self, line: usize) -> bool {
        match &self.filter.visible {
            Some(v) => v.binary_search(&(line as u32)).is_ok(),
            None => true,
        }
    }

    pub fn jump_match(&mut self, delta: i64) {
        if self.search.matches.is_empty() {
            return;
        }
        let n = self.search.matches.len() as i64;
        // Search covers the whole file, so a filter can be hiding this hit.
        // Scrolling to a hidden line lands on whatever row sits beside it and
        // selects nothing, so carry on to the next hit that is actually shown.
        let step = if delta < 0 { -1 } else { 1 };
        let mut at = self.search.current as i64 + delta;
        for _ in 0..n {
            let i = at.rem_euclid(n) as usize;
            let line = self.search.matches[i] as usize;
            if self.shows_line(line) {
                self.search.current = i;
                self.scroll_to_line(line);
                self.selected_line = Some(line);
                return;
            }
            at += step;
        }
    }

    pub fn scroll_to_line(&mut self, line: usize) {
        let row = self.row_of_line(line);
        let lead = self.rows_on_screen / 3;
        self.scroll_to_row = Some(row.saturating_sub(lead));
    }

    /// Puts a line in the middle of the view.
    ///
    /// Used by the minimap, where the pointer is pointing at a place in the file
    /// rather than asking to read on from it. Landing the line a third of the way
    /// down instead, the way [`Document::scroll_to_line`] does, leaves the view
    /// sitting above the pointer.
    pub fn centre_on_line(&mut self, line: usize) {
        let row = self.row_of_line(line);
        self.scroll_to_row = Some(row.saturating_sub(self.rows_on_screen / 2));
    }

    // --- filtering ------------------------------------------------------

    /// Compiles the rule set and, when it hides lines, scans the file to build
    /// the visible list. Highlight-only rule sets need no scan.
    pub fn apply_rules(&mut self) {
        self.filter.cancel.store(true, Ordering::Relaxed);
        self.filter.cancel = Arc::new(AtomicBool::new(false));
        self.filter.rx = None;
        self.filter.running = false;

        let compiled = match self.rules.compile() {
            Ok(c) => Arc::new(c),
            Err(e) => {
                self.filter.error = Some(e);
                return;
            }
        };
        self.filter.error = None;
        self.filter.compiled = Some(compiled.clone());

        if !compiled.filters_visibility() {
            self.filter.visible = None;
            self.filter.micros = 0;
            return;
        }

        let total = self.log.line_count();
        let chunks = total.div_ceil(FILTER_CHUNK);
        self.filter.done = Arc::new(AtomicUsize::new(0));
        self.filter.total = chunks;
        self.filter.running = true;

        let (tx, rx) = channel();
        let (log, cancel, done) = (
            self.log.clone(),
            self.filter.cancel.clone(),
            self.filter.done.clone(),
        );
        std::thread::spawn(move || {
            let started = Instant::now();
            let lines = scan_visible(&log, &compiled, &cancel, &done, total);
            let _ = tx.send((lines, started.elapsed().as_micros() as u64));
        });
        self.filter.rx = Some(rx);
    }

    /// True when filtering finished this frame.
    pub fn poll_filter(&mut self) -> bool {
        let Some(rx) = &self.filter.rx else {
            return false;
        };
        let Ok((lines, micros)) = rx.try_recv() else {
            return false;
        };
        self.filter.rx = None;
        self.filter.running = false;
        self.filter.micros = micros;
        self.filter.visible = Some(Arc::new(lines));
        true
    }

    pub fn set_preview(&mut self, rules: &RuleSet) {
        match rules.compile() {
            Ok(c) => {
                self.filter.preview = Some(Arc::new(c));
                self.filter.error = None;
            }
            // A half-typed regex fails to compile on nearly every keystroke, so
            // the last good preview stays on screen and only the message changes.
            Err(e) => self.filter.error = Some(e),
        }
    }

    pub fn clear_preview(&mut self) {
        self.filter.preview = None;
    }

    // --- tailing --------------------------------------------------------

    pub fn set_tailing(&mut self, on: bool, poll_ms: u64) {
        if on {
            self.tail_error = None;
            if self.tailer.is_none() {
                self.tailer = Some(Tailer::start(
                    self.log.clone(),
                    Duration::from_millis(poll_ms.max(50)),
                ));
            }
            self.follow_tail = true;
        } else {
            if let Some(t) = &self.tailer {
                t.stop();
            }
            self.tailer = None;
            self.follow_tail = false;
        }
    }

    pub fn is_tailing(&self) -> bool {
        // A tailer whose thread has ended is not following anything any more.
        self.tailer.as_ref().is_some_and(|t| t.is_running())
    }

    /// Notices new lines and keeps the view pinned to the end when following.
    /// Returns true when the view should repaint.
    ///
    /// `alert` is checked against every line that arrives, so a pattern worth
    /// waking up for can be noticed while nobody is looking at the window.
    pub fn poll_tail(&mut self, alert: Option<&Matcher>) -> bool {
        // The poll thread gives up when the file is truncated, replaced or
        // removed. Without this the tab keeps showing the following state over
        // lines that will never change again.
        if let Some(t) = &self.tailer {
            if !t.is_running() {
                self.tail_error = Some(
                    t.error()
                        .unwrap_or_else(|| "the file stopped being readable".into()),
                );
                self.tailer = None;
                self.follow_tail = false;
                return true;
            }
        }

        let grew = self
            .tailer
            .as_ref()
            .map(|t| t.take_changed())
            .unwrap_or(false);

        let count = self.log.line_count();
        let changed = grew || count != self.last_line_count;
        if !changed {
            return false;
        }
        let arrived = self.last_line_count..count;
        self.last_line_count = count;

        if let Some(matcher) = alert {
            self.check_alert(matcher, arrived);
        }

        // A CloudWatch or console tab is opened while its file is still empty or
        // holds only a header, so there was nothing to detect a format from yet.
        if self.format == LogFormat::Plain && count <= FORMAT_RETRY_LINES {
            self.format = parse::detect_format(&self.log.lines(0, FORMAT_SAMPLE_LINES));
        }

        // New lines have to go through the rules before they can be shown.
        if self.filter.visible.is_some() && !self.filter.running {
            self.apply_rules();
        }
        if self.follow_tail {
            self.scroll_to_row = Some(self.row_count().saturating_sub(self.rows_on_screen));
        }
        true
    }

    /// Counts the lines that just arrived and match the alert pattern.
    ///
    /// Capped, because a pattern that matches everything would otherwise read
    /// the whole of a fast-growing file on every poll. The count is what matters
    /// once it is past a handful anyway.
    fn check_alert(&mut self, matcher: &Matcher, arrived: std::ops::Range<usize>) {
        const MAX_SCAN: usize = 50_000;
        let start = arrived.start;
        let count = arrived.len().min(MAX_SCAN);
        for (offset, text) in self.log.lines(start, count).iter().enumerate() {
            if matcher.is_match(text.as_bytes()) {
                self.alert_hits += 1;
                self.alert_line.get_or_insert(start + offset);
            }
        }
    }

    /// Forgets the alerts, for when the user has looked at them.
    pub fn clear_alerts(&mut self) {
        self.alert_hits = 0;
        self.alert_line = None;
    }

    /// Distinct values a field actually takes in this file, so the filter
    /// dialog can offer them instead of asking the user to type one.
    ///
    /// Samples evenly rather than reading everything, because a file can hold
    /// tens of millions of lines and this runs while a dropdown is open.
    pub fn sample_field_values(&self, target: &Target, limit: usize) -> Vec<String> {
        const SAMPLE_LINES: usize = 20_000;
        let total = self.log.line_count();
        if total == 0 || limit == 0 {
            return Vec::new();
        }
        let step = (total / SAMPLE_LINES).max(1);

        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut line = 0;
        while line < total && seen.len() < limit {
            if let Some(text) = self.log.lines(line, 1).first() {
                if let Some(value) = filter::extract(text, target) {
                    let value = value.trim();
                    if !value.is_empty() && value.len() <= 120 {
                        seen.insert(value.to_string());
                    }
                }
            }
            line += step;
        }
        seen.into_iter().collect()
    }

    /// Field names worth offering, gathered from the same sample.
    pub fn sample_field_names(&self, limit: usize) -> Vec<String> {
        const SAMPLE_LINES: usize = 500;
        let total = self.log.line_count();
        if total == 0 {
            return Vec::new();
        }
        let step = (total / SAMPLE_LINES).max(1);

        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut line = 0;
        while line < total && seen.len() < limit {
            if let Some(text) = self.log.lines(line, 1).first() {
                for name in field_names_in(text) {
                    seen.insert(name);
                }
            }
            line += step;
        }
        seen.into_iter().collect()
    }

    pub fn is_busy(&self) -> bool {
        self.search.running || self.filter.running || !self.log.indexing_done()
    }

    // --- minimap --------------------------------------------------------

    /// Rebuilds the minimap when the file, the rules, the search or the widget
    /// height changed. Sampling touches tens of thousands of lines, so it runs
    /// on a worker thread. True when new buckets arrived.
    pub fn refresh_minimap(&mut self, height: usize) -> bool {
        let mut arrived = false;
        if let Some(rx) = &self.minimap.rx {
            if let Ok(buckets) = rx.try_recv() {
                self.minimap.buckets = buckets;
                self.minimap.running = false;
                self.minimap.rx = None;
                arrived = true;
            }
        }
        if self.minimap.running || height == 0 {
            return arrived;
        }

        let rules_id = self
            .filter
            .compiled
            .as_ref()
            .map_or(0, |r| Arc::as_ptr(r) as usize);
        // The hit count alone does not identify a search, so two queries with the
        // same number of hits would leave the first one's marks on the strip.
        let search_id = Arc::as_ptr(&self.search.matches) as usize;
        let key = (self.log.line_count(), height, search_id, rules_id);
        if self.minimap.key == Some(key) && !self.minimap.buckets.is_empty() {
            return arrived;
        }
        self.minimap.key = Some(key);
        self.minimap.running = true;

        let lines = key.0;
        let (tx, rx) = channel();
        let log = self.log.clone();
        let rules = self.filter.compiled.clone();
        let matches = self.search.matches.clone();
        let config = MinimapConfig {
            buckets: height.clamp(16, 2048),
            ..MinimapConfig::default()
        };
        self.minimap.requested = config.buckets;
        std::thread::spawn(move || {
            let buckets = minimap::build(lines, config, |line| {
                let text = log.lines(line, 1).into_iter().next().unwrap_or("");
                Sample {
                    level: parse::detect_level(text),
                    highlight: rules
                        .as_ref()
                        .and_then(|r| r.decide(text).highlights.first().map(|h| h.colour)),
                    is_match: matches.binary_search(&(line as u32)).is_ok(),
                }
            });
            let _ = tx.send(buckets);
        });
        self.minimap.rx = Some(rx);
        arrived
    }
}

/// Field names in one line: JSON keys and `key=value` tokens.
///
/// Deliberately simple, because it only feeds a dropdown. A name it misses
/// costs the user a typed field name, not a wrong result.
/// Display rows one file line takes.
///
/// Expanded JSON is not wrapped on top: a field too wide for the view scrolls
/// sideways, which keeps one field on one row.
pub fn rows_for(text: &str, cols: usize, wrapping: bool, json: bool) -> u32 {
    if json {
        if let Some(rows) = pretty::json_rows(text) {
            return rows;
        }
    }
    if wrapping {
        wrap::segment_count(text, cols)
    } else {
        1
    }
}

fn field_names_in(line: &str) -> Vec<String> {
    let mut names = Vec::new();

    // JSON keys: a quoted run followed by a colon.
    let mut i = 0;
    while let Some(open) = line[i..].find('"') {
        let start = i + open + 1;
        let Some(len) = line[start..].find('"') else {
            break;
        };
        let end = start + len;
        let after = line[end + 1..].trim_start();
        if after.starts_with(':') {
            let name = &line[start..end];
            if is_plain_name(name) {
                names.push(name.to_string());
            }
        }
        i = end + 1;
    }

    // key=value tokens.
    for token in line.split_whitespace() {
        if let Some((name, value)) = token.split_once('=') {
            if !value.is_empty() && is_plain_name(name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
}

/// Runs the rule set over every line, in parallel, and collects what survives.
fn scan_visible(
    log: &LogFile,
    rules: &CompiledRuleSet,
    cancel: &AtomicBool,
    done: &AtomicUsize,
    total: usize,
) -> Vec<u32> {
    let starts: Vec<usize> = (0..total).step_by(FILTER_CHUNK).collect();
    let parts: Vec<Vec<u32>> = starts
        .into_par_iter()
        .map(|start| {
            if cancel.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let count = FILTER_CHUNK.min(total - start);
            // Full lines, not display-cut ones, so filtering and search agree
            // about what a line over MAX_LINE_BYTES contains.
            let texts = log.lines_full(start, count);
            let mut keep = Vec::new();
            for (i, text) in texts.iter().enumerate() {
                if rules.shows(text) {
                    keep.push((start + i) as u32);
                }
            }
            done.fetch_add(1, Ordering::Relaxed);
            keep
        })
        .collect();

    let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for p in parts {
        out.extend_from_slice(&p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    fn open_with(lines: &[&str]) -> Document {
        let name = format!(
            "timburr-doc-test-{}-{}.log",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        let doc = Document::open(&path, RuleSet::default()).unwrap();
        while !doc.log.indexing_done() {
            std::thread::yield_now();
        }
        doc
    }

    #[test]
    fn an_alert_counts_matching_lines_and_remembers_the_first() {
        let mut doc = open_with(&["ok", "FATAL disk gone", "ok", "FATAL again"]);
        let matcher = Matcher::new("FATAL", MatchKind::LiteralNoCase).unwrap();

        doc.check_alert(&matcher, 0..4);

        assert_eq!(doc.alert_hits, 2);
        assert_eq!(doc.alert_line, Some(1));
    }

    #[test]
    fn an_alert_only_looks_at_the_lines_that_just_arrived() {
        let mut doc = open_with(&["FATAL early", "ok", "FATAL late"]);
        let matcher = Matcher::new("FATAL", MatchKind::LiteralNoCase).unwrap();

        doc.check_alert(&matcher, 1..3);

        assert_eq!(doc.alert_hits, 1);
        assert_eq!(doc.alert_line, Some(2));
    }

    #[test]
    fn clearing_alerts_forgets_them() {
        let mut doc = open_with(&["FATAL"]);
        let matcher = Matcher::new("FATAL", MatchKind::LiteralNoCase).unwrap();
        doc.check_alert(&matcher, 0..1);
        assert_eq!(doc.alert_hits, 1);

        doc.clear_alerts();
        assert_eq!(doc.alert_hits, 0);
        assert_eq!(doc.alert_line, None);
    }

    #[test]
    fn one_clicked_line_is_its_own_range() {
        let mut doc = open_with(&["a", "b", "c"]);
        doc.selected_line = Some(1);
        assert_eq!(doc.selected_range(), Some((1, 1)));
    }

    #[test]
    fn a_range_reads_the_same_either_way_round() {
        let mut doc = open_with(&["a", "b", "c"]);
        doc.selection_anchor = Some(2);
        doc.selected_line = Some(0);
        assert_eq!(doc.selected_range(), Some((0, 2)));
    }

    #[test]
    fn nothing_selected_is_no_range() {
        let doc = open_with(&["a"]);
        assert_eq!(doc.selected_range(), None);
    }

    #[test]
    fn select_all_covers_the_file() {
        let mut doc = open_with(&["a", "b", "c"]);
        doc.select_all();
        assert_eq!(doc.selected_range(), Some((0, 2)));
    }

    #[test]
    fn select_all_on_an_empty_file_selects_nothing() {
        let name = format!(
            "timburr-doc-test-empty-{}-{}.log",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, "").unwrap();
        let mut doc = Document::open(&path, RuleSet::default()).unwrap();
        doc.select_all();
        assert_eq!(doc.selected_range(), None);
    }

    #[test]
    fn copying_keeps_one_line_per_line() {
        let doc = open_with(&["a", "b", "c"]);
        assert_eq!(doc.selected_text(0, 2, 1024), ("a\nb\nc\n".into(), false));
    }

    #[test]
    fn the_cap_cuts_the_copy_short() {
        let doc = open_with(&["aaaa", "bbbb", "cccc"]);
        let (text, capped) = doc.selected_text(0, 2, 6);
        assert!(capped);
        assert_eq!(text, "aaaa\n");
    }

    #[test]
    fn dragging_across_a_line_picks_out_those_characters() {
        let mut doc = open_with(&["hello wide world"]);
        doc.text_selection = Some(TextSpan {
            line: 0,
            anchor: 6,
            head: 10,
        });
        assert_eq!(doc.dragged_out_text().as_deref(), Some("wide"));

        // Dragging right to left picks out the same characters.
        doc.text_selection = Some(TextSpan {
            line: 0,
            anchor: 10,
            head: 6,
        });
        assert_eq!(doc.dragged_out_text().as_deref(), Some("wide"));
    }

    #[test]
    fn a_span_running_past_the_line_stops_at_its_end() {
        let mut doc = open_with(&["short"]);
        doc.text_selection = Some(TextSpan {
            line: 0,
            anchor: 2,
            head: 900,
        });
        assert_eq!(doc.dragged_out_text().as_deref(), Some("ort"));
    }

    #[test]
    fn a_span_that_picked_out_nothing_is_not_a_selection() {
        let mut doc = open_with(&["hello"]);
        doc.text_selection = Some(TextSpan {
            line: 0,
            anchor: 3,
            head: 3,
        });
        assert_eq!(doc.dragged_out_text(), None);
    }

    #[test]
    fn a_span_never_splits_a_character() {
        let mut doc = open_with(&["caf\u{e9} noir"]);
        doc.text_selection = Some(TextSpan {
            line: 0,
            anchor: 0,
            head: 4,
        });
        assert_eq!(doc.dragged_out_text().as_deref(), Some("caf\u{e9}"));
    }

    #[test]
    fn rows_for_counts_one_row_per_expanded_field() {
        let json = r#"{"a":1,"b":2}"#;
        // { "a": 1, "b": 2 }, one row each.
        assert_eq!(rows_for(json, 80, false, true), 4);
        assert_eq!(rows_for(json, 80, false, false), 1);
    }

    #[test]
    fn rows_for_leaves_a_line_without_json_to_the_wrap_setting() {
        let plain = "a ".repeat(60);
        assert_eq!(rows_for(&plain, 80, false, true), 1);
        assert!(rows_for(&plain, 80, true, true) > 1);
    }

    #[test]
    fn expanded_json_is_not_wrapped_on_top() {
        let json = format!(r#"{{"a":"{}"}}"#, "x".repeat(400));
        assert_eq!(rows_for(&json, 80, true, true), 3);
    }

    #[test]
    fn a_filter_keeps_its_hidden_lines_off_the_clipboard() {
        let mut doc = open_with(&["a", "b", "c", "d"]);
        doc.filter.visible = Some(Arc::new(vec![1, 3]));
        doc.select_all();
        assert_eq!(doc.selected_range(), Some((1, 3)));
        assert_eq!(doc.selected_text(1, 3, 1024), ("b\nd\n".into(), false));
    }
}
