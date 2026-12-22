//! Combining several open files into one time-ordered view.
//!
//! The merged result is written to a real file in the temp directory and then
//! opened as an ordinary tab. That way indexing, search, filtering and the
//! minimap all work on it with no special cases.

use crate::merge::{merge_by_time, SourceRef};
use crate::{parse, LogFile};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// Lines taken from any one file. A merge is for following a request across
/// services, not for concatenating two enormous files, so this stays modest.
const MAX_LINES_PER_SOURCE: usize = 2_000_000;

/// Writes every source into one file ordered by timestamp and returns its path.
pub fn write_merged(sources: &[(String, Arc<LogFile>)]) -> Result<PathBuf, String> {
    if sources.len() < 2 {
        return Err("need at least two files to merge".into());
    }

    // Timestamps are needed for every line, so wait for the indexes to finish.
    for (_, log) in sources {
        while !log.indexing_done() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    let mut truncated = false;
    let mut per_source: Vec<Vec<SourceRef>> = Vec::with_capacity(sources.len());
    for (index, (_, log)) in sources.iter().enumerate() {
        let total = log.line_count();
        let take = total.min(MAX_LINES_PER_SOURCE);
        truncated |= take < total;

        let mut refs = Vec::with_capacity(take);
        // Read in blocks so one huge Vec of borrowed strings is never built.
        const BLOCK: usize = 65_536;
        let mut start = 0;
        while start < take {
            let count = BLOCK.min(take - start);
            for (offset, text) in log.lines(start, count).iter().enumerate() {
                refs.push(SourceRef {
                    source: index as u16,
                    line: (start + offset) as u32,
                    timestamp: parse::detect_timestamp(text),
                });
            }
            start += count;
        }
        per_source.push(refs);
    }

    let ordered = merge_by_time(per_source);

    // A millisecond stamp alone is guessable and collides, so this goes through
    // the same create_new path every other output file uses.
    let (path, file) =
        super::scratch::new_output_file("pabrica-merged").map_err(|e| e.to_string())?;
    let mut out = BufWriter::with_capacity(4 * 1024 * 1024, file);

    // A tag per line says which file it came from, since that is the whole point.
    let width = sources
        .iter()
        .map(|(title, _)| title.len())
        .max()
        .unwrap_or(0);

    for entry in &ordered {
        let Some((title, log)) = sources.get(entry.source as usize) else {
            continue;
        };
        let Some(text) = log.lines(entry.line as usize, 1).into_iter().next() else {
            continue;
        };
        writeln!(out, "[{title:<width$}] {text}").map_err(|e| e.to_string())?;
    }
    if truncated {
        // The caller shows the file either way, so say so inside it. This has to
        // go in before the flush, or the one line that says the merge was cut
        // short is the one line that may never reach the disk.
        writeln!(
            out,
            "[timburr] merge stopped at {MAX_LINES_PER_SOURCE} lines per file"
        )
        .map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())?;

    Ok(path)
}
