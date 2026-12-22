//! Joining the parts of one rotated log back into a single stream.
//!
//! A rotating logger splits one logical log across several files: `app.log` is
//! the file being written now, and the older content sits in `app.log.1`,
//! `app-2026-01-30.log` and friends. Those parts belong end to end in rotation
//! order. That is a different job from [`crate::merge`], which interleaves
//! several separate logs by timestamp.
//!
//! Nothing here parses log lines. The parts are copied byte for byte, with one
//! newline added between parts when a part does not end in one.
//!
//! Gzipped parts (`.gz`, `.gzip`) are unpacked as they are copied, because a
//! rotating logger usually compresses what it archives. Other formats (`.zip`,
//! `.bz2`, `.xz`, `.zst`) are skipped, there being no decompressor for them.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Read buffer reused across every part, so a gigabyte part never lands in memory.
const COPY_BUF_BYTES: usize = 64 * 1024;

/// Extensions this module decompresses on the way past.
const GZIP_EXTS: [&str; 2] = ["gz", "gzip"];

/// Extensions this module still refuses to read, because it cannot decompress
/// them. A part named with one of these is left out of a rotated set.
const COMPRESSED_EXTS: [&str; 4] = ["zip", "bz2", "xz", "zst"];

/// Opens a part header line. Same banner GNU tail writes for several files.
pub const HEADER_OPEN: &str = "==> ";
/// Closes a part header line.
pub const HEADER_CLOSE: &str = " <==";

/// What [`write_concatenated`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    /// Bytes written, headers included.
    pub bytes: u64,
    /// Every part header, in the order they were written.
    pub headers: Vec<PartHeader>,
}

/// Where one part starts in the joined file, and which file it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartHeader {
    /// Byte offset of the header line in the joined file.
    pub byte: u64,
    pub name: String,
    pub path: PathBuf,
}

/// One part of a rotated log, with the key used to order it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub path: PathBuf,
    /// Lower sorts earlier, meaning older.
    pub order: RotationKey,
}

/// How a part was ordered, kept so a caller can explain the result.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RotationKey {
    /// A stamp in the name, for example `app-2026-01-31.log` or
    /// `app.2026-01-31@16.38.49.log`. Sorted oldest first. `seconds` is the time
    /// of day when the name carries one, and 0 when it is a date on its own.
    Stamp {
        year: i32,
        month: u32,
        day: u32,
        seconds: u32,
    },
    /// A numeric suffix, for example app.log.3. Higher numbers are older, so
    /// this is stored already inverted: the caller can sort ascending throughout.
    Counter(i64),
    /// The live file, which is always the newest part.
    Current,
}

/// Finds the rotated siblings of `path` in its own directory.
///
/// Recognises these shapes, where `app.log` is the live file:
///   app.log.1  app.log.2      (numeric suffix, higher is older)
///   app.1.log  app.2.log      (numeric before the extension)
///   app-2026-01-31.log        (date in the name)
///   app.log.2026-01-31
///
/// `-`, `_` and `.` all work as the separator in front of the marker, so
/// `app.log-20260131` and `app_2.log` are recognised too.
///
/// Returns every part including `path` itself, ordered oldest first, so
/// concatenating them in order reproduces the original stream. A file with no
/// siblings comes back as a single part.
///
/// A sibling has to be the same base name plus a recognised marker, so `app.log`
/// never picks up `other.log` or `app-backup.txt`. A gzipped sibling such as
/// `app.log.1.gz` joins the set and is unpacked as it is read. One compressed in
/// a format there is no decompressor for is skipped.
///
/// `path` may be the live file or any rotated part. Errors: `path` missing or
/// unreadable, `path` naming a directory, or the directory itself unreadable.
/// Directory entries that cannot be read, and names that are not valid UTF-8,
/// are skipped rather than failing the whole call.
pub fn find_parts(path: &Path) -> io::Result<Vec<Part>> {
    let name = file_name(path)?;
    if fs::metadata(path)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a directory, not a log file", path.display()),
        ));
    }

    let base = parse_rotated(&name).map_or_else(|| strip_gzip_ext(&name).to_owned(), |(b, _)| b);
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };

    let mut parts = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let Some(found) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        // A gzipped live file, app.log.gz, is still the live file.
        let order = if strip_gzip_ext(&found) == base {
            RotationKey::Current
        } else {
            match parse_rotated(&found) {
                Some((b, key)) if b == base => key,
                _ => continue,
            }
        };
        parts.push(Part {
            path: entry.path(),
            order,
        });
    }

    // The listing can miss the file itself, for instance when the caller spelled
    // the name with different casing. Never hand back nothing.
    if parts.is_empty() {
        parts.push(Part {
            path: path.to_path_buf(),
            order: RotationKey::Current,
        });
    }
    sort_parts(&mut parts);
    Ok(parts)
}

/// Orders parts that the caller chose by hand, using the same rules.
/// Anything that does not parse keeps the caller's order, after the ones that do.
///
/// A name with no rotation marker counts as the live file when another name in
/// the list rotates from it, so `[app.log, app.log.2]` orders as expected.
/// Everything else is left in the caller's order at the end. Nothing is dropped
/// and no file is touched, so a path that does not exist still comes back.
pub fn order_parts(paths: &[PathBuf]) -> Vec<Part> {
    let names: Vec<Option<String>> = paths
        .iter()
        .map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .collect();
    let parsed: Vec<Option<(String, RotationKey)>> = names
        .iter()
        .map(|n| n.as_deref().and_then(parse_rotated))
        .collect();
    let bases: HashSet<&str> = parsed.iter().flatten().map(|(b, _)| b.as_str()).collect();

    let mut ordered: Vec<(u8, RotationKey, usize)> = (0..paths.len())
        .map(|i| match &parsed[i] {
            Some((_, key)) => (0, key.clone(), i),
            None => match names[i].as_deref() {
                Some(n) if bases.contains(n) => (0, RotationKey::Current, i),
                _ => (1, RotationKey::Current, i),
            },
        })
        .collect();
    ordered.sort();

    ordered
        .into_iter()
        .map(|(_, order, i)| Part {
            path: paths[i].clone(),
            order,
        })
        .collect()
}

/// Joins the parts into `out`, oldest first, and reports what was written.
///
/// Each part is introduced by a header line naming its file, in the same
/// `==> name <==` form GNU tail uses for several files, so a reader can see
/// where one part ends and the next begins. The returned [`Joined`] carries the
/// byte offset of every header, which is what lets a viewer draw them as
/// dividers rather than as log lines.
///
/// A part that does not end in a newline gets one, so the last line of one part
/// and the first of the next never run together. An empty part still gets its
/// header, because "this file was empty" is worth seeing.
///
/// Streams through a fixed buffer, so a part is never held in memory.
///
/// Errors: an empty part list gives `InvalidInput` and `out` is not created, and
/// so does naming one of the parts as `out`. A part that is missing or
/// unreadable, or that disappears part way through, fails the whole call with
/// that part's io error. `out` is left holding whatever had been written by then,
/// so the caller should treat it as scrap and delete it.
pub fn write_concatenated(parts: &[Part], out: &Path) -> io::Result<Joined> {
    write_concatenated_reporting(parts, out, &Progress::default())
}

/// What a running join has written so far, and whether it should stop.
///
/// A set can run to hundreds of files and hundreds of megabytes, so the join
/// belongs on a worker thread. This is how the thread says where it is and how
/// the caller calls it off.
#[derive(Debug, Default)]
pub struct Progress {
    written: AtomicU64,
    cancel: AtomicBool,
}

impl Progress {
    /// Bytes written into the output so far, headers included.
    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    /// Asks the join to stop at the next chunk boundary. Safe to call twice.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// [`write_concatenated`], reporting where it is and stopping when asked.
///
/// A cancelled join returns `Interrupted`, and `out` holds whatever had been
/// written, so the caller should delete it.
pub fn write_concatenated_reporting(
    parts: &[Part],
    out: &Path,
    progress: &Progress,
) -> io::Result<Joined> {
    if parts.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no parts to concatenate",
        ));
    }
    if let Some(part) = parts.iter().find(|p| same_file(&p.path, out)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is both a part and the output", part.path.display()),
        ));
    }

    let mut writer = io::BufWriter::new(fs::File::create(out)?);
    let mut buf = vec![0u8; COPY_BUF_BYTES];
    let mut written: u64 = 0;
    let mut headers = Vec::with_capacity(parts.len());

    // One part needs no divider: a banner naming the only file says nothing.
    // This is the path a lone gzipped log takes, which should read as the log
    // rather than as a set of one.
    let label_parts = parts.len() > 1;

    for part in parts {
        let mut file = open_part(&part.path)?;

        let name = part
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| part.path.to_string_lossy().to_string());
        if label_parts {
            let header = format!("{HEADER_OPEN}{name}{HEADER_CLOSE}\n");
            headers.push(PartHeader {
                byte: written,
                name,
                path: part.path.clone(),
            });
            writer.write_all(header.as_bytes())?;
            written += header.len() as u64;
        }

        let mut last_byte = None;
        loop {
            if progress.cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "the join was cancelled",
                ));
            }
            let read = match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            writer.write_all(&buf[..read])?;
            written += read as u64;
            progress.written.store(written, Ordering::Relaxed);
            last_byte = Some(buf[read - 1]);
        }
        if last_byte.is_some_and(|b| b != b'\n') {
            writer.write_all(b"\n")?;
            written += 1;
        }
    }

    writer.flush()?;
    progress.written.store(written, Ordering::Relaxed);
    Ok(Joined {
        bytes: written,
        headers,
    })
}

/// Total size of the parts, for telling the user what they are about to build.
///
/// A part whose size cannot be read counts as zero, so this is an estimate and
/// never fails. The concatenated file can end up a few bytes larger, one per part
/// that needed a newline added.
///
/// A gzipped part counts what it will be once unpacked, taken from the size gzip
/// records in its own trailer, so the progress share means something.
pub fn total_bytes(parts: &[Part]) -> u64 {
    parts.iter().fold(0u64, |acc, p| {
        let bytes = match is_gzipped(&p.path) {
            true => unpacked_size(&p.path),
            false => fs::metadata(&p.path).map(|m| m.len()).ok(),
        };
        acc.saturating_add(bytes.unwrap_or(0))
    })
}

/// What a gzip file unpacks to, from the ISIZE field in its last four bytes.
///
/// That field holds the size modulo 4 GiB, so a member larger than that reads
/// low. Rotated log parts are far smaller, and a low estimate only makes the
/// progress share run ahead rather than breaking anything.
fn unpacked_size(path: &Path) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    let mut file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() < 4 {
        return None;
    }
    file.seek(SeekFrom::End(-4)).ok()?;
    let mut trailer = [0u8; 4];
    file.read_exact(&mut trailer).ok()?;
    Some(u32::from_le_bytes(trailer) as u64)
}

/// Oldest first, with the path breaking ties so the order is total and repeatable.
fn sort_parts(parts: &mut [Part]) {
    parts.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.path.cmp(&b.path)));
}

fn file_name(path: &Path) -> io::Result<String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} has no usable file name", path.display()),
            )
        })
}

/// Splits a rotated name into the live file name it rotates from, plus its key.
/// `None` when the name carries no recognised marker, which includes the live
/// file itself and anything compressed in a format this cannot read.
///
/// A gzip extension is taken off first, so `app.log.1.gz` rotates from `app.log`
/// exactly as `app.log.1` does.
fn parse_rotated(name: &str) -> Option<(String, RotationKey)> {
    if is_compressed(name) {
        return None;
    }
    let name = strip_gzip_ext(name);
    if let Some((base, key)) = strip_marker(name) {
        return Some((base.to_owned(), key));
    }
    // The marker can sit before the extension instead: app.1.log.
    let (stem, ext) = name.rsplit_once('.')?;
    let (base, key) = strip_marker(stem)?;
    Some((format!("{base}.{ext}"), key))
}

fn is_compressed(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, ext)) => COMPRESSED_EXTS.iter().any(|c| ext.eq_ignore_ascii_case(c)),
        None => false,
    }
}

/// The name without its gzip extension, unchanged when it has none.
fn strip_gzip_ext(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext)) if GZIP_EXTS.iter().any(|g| ext.eq_ignore_ascii_case(g)) => stem,
        _ => name,
    }
}

/// Whether this path is gzipped, and so needs decompressing as it is read.
pub fn is_gzipped(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| strip_gzip_ext(n) != n)
}

/// Opens a part for reading, decompressing it when it is gzipped.
///
/// A multi-member gzip file, which is what `cat a.gz b.gz > both.gz` produces,
/// is read whole rather than stopping after the first member.
fn open_part(path: &Path) -> io::Result<Box<dyn Read>> {
    let file = fs::File::open(path)?;
    if is_gzipped(path) {
        Ok(Box::new(flate2::read::MultiGzDecoder::new(
            io::BufReader::new(file),
        )))
    } else {
        Ok(Box::new(file))
    }
}

/// How long a stamp can be, longest first, so `2026-01-31@16.38.49` is read
/// whole rather than as the date with a counter of 49 after it.
///
/// A stamp is a date of 8 or 10 characters, then a time of 6 or 8, with or
/// without a separator between the two.
const STAMP_WIDTHS: [usize; 8] = [19, 18, 17, 16, 15, 14, 10, 8];

/// Strips a trailing separator plus marker, for example `.1` or `-2026-01-31`.
/// Stamps are tried first, since their own dashes and dots would otherwise read
/// as the separator in front of a two digit counter.
fn strip_marker(s: &str) -> Option<(&str, RotationKey)> {
    let b = s.as_bytes();
    for width in STAMP_WIDTHS {
        if b.len() > width + 1 && is_sep(b[b.len() - width - 1]) {
            if let Some(key) = parse_stamp(&s[b.len() - width..]) {
                return Some((&s[..b.len() - width - 1], key));
            }
        }
    }
    // A name that is only a stamp, such as 2026-01-31.log, has no separator in
    // front of it. Without this the day number reads as a rotation counter and
    // the parts come back newest first.
    if let Some(key) = parse_stamp(s) {
        return Some(("", key));
    }
    let i = s.rfind(is_sep_char)?;
    let key = parse_counter(&s[i + 1..])?;
    let base = &s[..i];
    if base.is_empty() {
        return None;
    }
    Some((base, key))
}

fn is_sep(b: u8) -> bool {
    matches!(b, b'.' | b'-' | b'_')
}

fn is_sep_char(c: char) -> bool {
    matches!(c, '.' | '-' | '_')
}

/// Reads a date, and the time after it when the name carries one. The two may
/// be run together or divided by `@`, `T`, `.`, `-` or `_`, which covers
/// `app.2026-01-31@16.38.49.log` and `app-20260131T163849.log` alike.
fn parse_stamp(s: &str) -> Option<RotationKey> {
    if let Some(key) = parse_date(s) {
        return Some(key);
    }
    for date_len in [10usize, 8] {
        let Some(date) = s.get(..date_len) else {
            continue;
        };
        let Some(RotationKey::Stamp {
            year, month, day, ..
        }) = parse_date(date)
        else {
            continue;
        };
        let rest = s.get(date_len..).unwrap_or_default();
        let rest = rest.strip_prefix(is_time_sep).unwrap_or(rest);
        if let Some(seconds) = parse_time(rest) {
            return Some(RotationKey::Stamp {
                year,
                month,
                day,
                seconds,
            });
        }
    }
    None
}

/// What can stand between the date and the time in one stamp.
fn is_time_sep(c: char) -> bool {
    matches!(c, '@' | 'T' | 't' | '.' | '-' | '_' | ' ')
}

/// Reads `HH.MM.SS`, `HH-MM-SS`, `HH_MM_SS`, `HH:MM:SS` or `HHMMSS` as seconds
/// since midnight.
fn parse_time(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    let (h, m, sec) = match b.len() {
        8 => {
            if !(is_sep(b[2]) || b[2] == b':') || b[2] != b[5] {
                return None;
            }
            (s.get(0..2)?, s.get(3..5)?, s.get(6..8)?)
        }
        6 => (s.get(0..2)?, s.get(2..4)?, s.get(4..6)?),
        _ => return None,
    };
    let (h, m, sec) = (digits(h)?, digits(m)?, digits(sec)?);
    if h > 23 || m > 59 || sec > 60 {
        return None;
    }
    Some(h * 3600 + m * 60 + sec)
}

/// Reads `YYYY-MM-DD`, `YYYY_MM_DD`, `YYYY.MM.DD` or `YYYYMMDD`.
fn parse_date(s: &str) -> Option<RotationKey> {
    let b = s.as_bytes();
    // Byte offsets only line up with characters when every byte is ASCII, and a
    // sibling file can be named anything, so never slice blind.
    let (y, m, d) = match b.len() {
        10 => {
            if !is_sep(b[4]) || b[4] != b[7] {
                return None;
            }
            (s.get(0..4)?, s.get(5..7)?, s.get(8..10)?)
        }
        8 => (s.get(0..4)?, s.get(4..6)?, s.get(6..8)?),
        _ => return None,
    };
    let (y, m, d) = (digits(y)? as i32, digits(m)?, digits(d)?);
    if !(1000..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(RotationKey::Stamp {
        year: y,
        month: m,
        day: d,
        seconds: 0,
    })
}

/// A higher counter is older, so the value is stored negated and sorts ascending.
fn parse_counter(s: &str) -> Option<RotationKey> {
    // 18 digits is the widest that cannot overflow i64.
    if s.is_empty() || s.len() > 18 {
        return None;
    }
    Some(RotationKey::Counter(-(digits(s)? as i64)))
}

fn digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Best effort identity check, so concatenating into one of the inputs is refused.
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A directory under the system temp dir that deletes itself when dropped,
    /// so a failing assertion still leaves nothing behind.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU32 = AtomicU32::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "timburr-concat-{tag}-{}-{nanos}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn write(&self, name: &str, body: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, body).expect("write part");
            path
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        /// Writes `body` gzipped, the way a rotating logger archives a part.
        fn write_gz(&self, name: &str, body: &str) -> PathBuf {
            let path = self.0.join(name);
            let file = fs::File::create(&path).expect("create gz part");
            let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            encoder.write_all(body.as_bytes()).expect("compress part");
            encoder.finish().expect("finish gz part");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(parts: &[Part]) -> Vec<String> {
        parts
            .iter()
            .map(|p| p.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn numeric_suffix_orders_higher_as_older() {
        let dir = TempDir::new("numeric");
        let live = dir.write("app.log", "live\n");
        dir.write("app.log.1", "one\n");
        dir.write("app.log.2", "two\n");
        dir.write("app.log.10", "ten\n");

        let parts = find_parts(&live).expect("find parts");
        assert_eq!(
            names(&parts),
            ["app.log.10", "app.log.2", "app.log.1", "app.log"]
        );
        assert_eq!(parts[0].order, RotationKey::Counter(-10));
        assert_eq!(parts[3].order, RotationKey::Current);
    }

    #[test]
    fn numeric_before_extension_is_recognised() {
        let dir = TempDir::new("preext");
        let live = dir.write("app.log", "live\n");
        dir.write("app.1.log", "one\n");
        dir.write("app.2.log", "two\n");

        let parts = find_parts(&live).expect("find parts");
        assert_eq!(names(&parts), ["app.2.log", "app.1.log", "app.log"]);
    }

    #[test]
    fn dates_order_chronologically() {
        let dir = TempDir::new("dates");
        let live = dir.write("app.log", "live\n");
        dir.write("app-2026-02-01.log", "feb\n");
        dir.write("app-2026-01-30.log", "jan\n");

        let parts = find_parts(&live).expect("find parts");
        assert_eq!(
            names(&parts),
            ["app-2026-01-30.log", "app-2026-02-01.log", "app.log"]
        );
        assert_eq!(
            parts[0].order,
            RotationKey::Stamp {
                year: 2026,
                month: 1,
                day: 30,
                seconds: 0,
            }
        );
    }

    #[test]
    fn a_date_and_time_in_the_name_is_one_stamp() {
        // Command Centre starts a new file per run and stamps the name with the
        // date and the time. Read as a date plus a counter, the seconds become
        // the counter and every file gets a base name of its own, so the set
        // never joins.
        let dir = TempDir::new("stamped");
        let live = dir.write(
            "Command_centre.log",
            "live
",
        );
        dir.write(
            "Command_centre.2025-09-25@16.41.09.log",
            "sep
",
        );
        dir.write(
            "Command_centre.2025-07-07@16.38.49.log",
            "jul
",
        );
        dir.write(
            "Command_centre.2025-07-07@09.02.11.log",
            "jul early
",
        );

        let parts = find_parts(&live).expect("find parts");

        assert_eq!(
            names(&parts),
            [
                "Command_centre.2025-07-07@09.02.11.log",
                "Command_centre.2025-07-07@16.38.49.log",
                "Command_centre.2025-09-25@16.41.09.log",
                "Command_centre.log",
            ]
        );
        assert_eq!(
            parts[0].order,
            RotationKey::Stamp {
                year: 2025,
                month: 7,
                day: 7,
                seconds: 9 * 3600 + 2 * 60 + 11,
            }
        );
    }

    #[test]
    fn a_time_is_read_however_it_is_written() {
        for name in [
            "app.2026-01-31@16.38.49.log",
            "app.2026-01-31T163849.log",
            "app-20260131-16.38.49.log",
            "app_20260131163849.log",
        ] {
            let parsed = parse_rotated(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(parsed.0, "app.log", "{name}");
            assert_eq!(
                parsed.1,
                RotationKey::Stamp {
                    year: 2026,
                    month: 1,
                    day: 31,
                    seconds: 16 * 3600 + 38 * 60 + 49,
                },
                "{name}"
            );
        }
    }

    #[test]
    fn a_counter_is_still_a_counter() {
        // The stamp widths must not swallow an ordinary numeric rotation.
        let (base, key) = parse_rotated("app.log.12").expect("parsed");
        assert_eq!(base, "app.log");
        assert!(matches!(key, RotationKey::Counter(_)));
    }

    #[test]
    fn date_after_the_extension_is_recognised() {
        let dir = TempDir::new("datesuffix");
        let live = dir.write("app.log", "live\n");
        dir.write("app.log.2026-01-31", "jan\n");
        dir.write("app.log-20260130", "jan30\n");

        let parts = find_parts(&live).expect("find parts");
        assert_eq!(
            names(&parts),
            ["app.log-20260130", "app.log.2026-01-31", "app.log"]
        );
    }

    #[test]
    fn a_lone_file_is_one_part() {
        let dir = TempDir::new("lone");
        let live = dir.write("app.log", "live\n");
        dir.write("notes.md", "unrelated\n");

        let parts = find_parts(&live).expect("find parts");
        assert_eq!(names(&parts), ["app.log"]);
        assert_eq!(parts[0].order, RotationKey::Current);
    }

    #[test]
    fn unrelated_siblings_and_unreadable_compression_are_ignored() {
        let dir = TempDir::new("ignore");
        let live = dir.write("app.log", "live\n");
        dir.write("app.log.1", "one\n");
        dir.write("other.log", "other\n");
        dir.write("other.log.1", "other one\n");
        dir.write("app-backup.txt", "backup\n");
        // Formats there is no decompressor for stay out of the set.
        dir.write("app.log.2.zst", "compressed\n");
        dir.write("app.log.3.bz2", "compressed\n");

        let parts = find_parts(&live).expect("find parts");
        assert_eq!(names(&parts), ["app.log.1", "app.log"]);
    }

    #[test]
    fn a_rotated_part_finds_its_own_family() {
        let dir = TempDir::new("frompart");
        dir.write("app.log", "live\n");
        let rotated = dir.write("app.log.2", "two\n");
        dir.write("app.log.1", "one\n");

        let parts = find_parts(&rotated).expect("find parts");
        assert_eq!(names(&parts), ["app.log.2", "app.log.1", "app.log"]);
    }

    #[test]
    fn a_missing_path_is_an_error() {
        let dir = TempDir::new("missing");
        let err = find_parts(&dir.join("nope.log")).expect_err("missing file");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn order_parts_keeps_unparseable_names_last() {
        let paths = vec![
            PathBuf::from("/logs/app.log"),
            PathBuf::from("/logs/notes"),
            PathBuf::from("/logs/app.log.2"),
            PathBuf::from("/logs/app.log.10"),
            PathBuf::from("/logs/app.log.1"),
        ];

        let parts = order_parts(&paths);
        assert_eq!(
            names(&parts),
            ["app.log.10", "app.log.2", "app.log.1", "app.log", "notes"]
        );
        assert_eq!(parts.len(), paths.len());
    }

    #[test]
    fn order_parts_leaves_two_unparseable_names_in_caller_order() {
        let paths = vec![
            PathBuf::from("zeta"),
            PathBuf::from("app.log.1"),
            PathBuf::from("alpha"),
        ];
        assert_eq!(names(&order_parts(&paths)), ["app.log.1", "zeta", "alpha"]);
    }

    #[test]
    fn concatenation_joins_parts_oldest_first() {
        let dir = TempDir::new("concat");
        let live = dir.write("app.log", "three\n");
        dir.write("app.log.1", "two\n");
        dir.write("app.log.2", "one\n");

        let parts = find_parts(&live).expect("find parts");
        let out = dir.join("joined.log");
        let joined = write_concatenated(&parts, &out).expect("concatenate");

        let body = fs::read_to_string(&out).expect("read output");
        assert_eq!(
            body,
            "==> app.log.2 <==\none\n==> app.log.1 <==\ntwo\n==> app.log <==\nthree\n"
        );
        assert_eq!(joined.bytes, body.len() as u64);
    }

    #[test]
    fn every_part_is_introduced_by_a_header_at_a_known_offset() {
        let dir = TempDir::new("headers");
        let live = dir.write("app.log", "three\n");
        dir.write("app.log.1", "two\n");

        let parts = find_parts(&live).expect("find parts");
        let out = dir.join("joined.log");
        let joined = write_concatenated(&parts, &out).expect("concatenate");

        let names: Vec<&str> = joined.headers.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["app.log.1", "app.log"]);

        // Each offset is where that header line starts in the joined file.
        let body = fs::read(&out).expect("read output");
        for header in &joined.headers {
            let at = &body[header.byte as usize..];
            let expected = format!("{HEADER_OPEN}{}{HEADER_CLOSE}", header.name);
            assert!(
                at.starts_with(expected.as_bytes()),
                "header for {} not at byte {}",
                header.name,
                header.byte
            );
        }
    }

    #[test]
    fn a_join_reports_how_far_it_got() {
        let dir = TempDir::new("progress");
        let live = dir.write(
            "app.log", "three
",
        );
        dir.write(
            "app.log.1",
            "two
",
        );
        let out = dir.0.join("joined.log");

        let parts = find_parts(&live).expect("find parts");
        let progress = Progress::default();
        assert_eq!(progress.written(), 0);

        let joined = write_concatenated_reporting(&parts, &out, &progress).expect("join");

        assert_eq!(progress.written(), joined.bytes);
        assert!(!progress.cancelled());
    }

    #[test]
    fn a_cancelled_join_stops_and_says_so() {
        let dir = TempDir::new("cancelled");
        let live = dir.write(
            "app.log", "three
",
        );
        dir.write(
            "app.log.1",
            "two
",
        );
        let out = dir.0.join("joined.log");

        let parts = find_parts(&live).expect("find parts");
        let progress = Progress::default();
        progress.cancel();

        let err = write_concatenated_reporting(&parts, &out, &progress).expect_err("cancelled");

        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn a_part_without_a_trailing_newline_gets_one() {
        let dir = TempDir::new("newline");
        let live = dir.write("app.log", "second");
        dir.write("app.log.1", "first");

        let parts = find_parts(&live).expect("find parts");
        let out = dir.join("joined.log");
        let joined = write_concatenated(&parts, &out).expect("concatenate");

        let body = fs::read_to_string(&out).expect("read output");
        assert_eq!(body, "==> app.log.1 <==\nfirst\n==> app.log <==\nsecond\n");
        assert_eq!(joined.bytes, body.len() as u64);
    }

    #[test]
    fn an_empty_part_adds_only_its_header() {
        let dir = TempDir::new("emptypart");
        let live = dir.write("app.log", "second\n");
        dir.write("app.log.1", "");

        let parts = find_parts(&live).expect("find parts");
        let out = dir.join("joined.log");
        write_concatenated(&parts, &out).expect("concatenate");
        assert_eq!(
            fs::read_to_string(&out).expect("read output"),
            "==> app.log.1 <==\n==> app.log <==\nsecond\n"
        );
    }

    #[test]
    fn writing_over_a_part_is_refused() {
        let dir = TempDir::new("overwrite");
        let live = dir.write("app.log", "live\n");
        let parts = find_parts(&live).expect("find parts");
        let err = write_concatenated(&parts, &live).expect_err("same file");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(&live).expect("read part"), "live\n");
    }

    #[test]
    fn a_missing_part_fails_the_write() {
        let dir = TempDir::new("gone");
        let parts = vec![Part {
            path: dir.join("vanished.log"),
            order: RotationKey::Current,
        }];
        let err = write_concatenated(&parts, &dir.join("out.log")).expect_err("missing part");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn total_bytes_sums_the_parts() {
        let dir = TempDir::new("sizes");
        let live = dir.write("app.log", "three\n");
        dir.write("app.log.1", "two\n");
        dir.write("app.log.2", "one\n");

        let parts = find_parts(&live).expect("find parts");
        assert_eq!(total_bytes(&parts), 14);
    }

    #[test]
    fn total_bytes_counts_a_missing_part_as_zero() {
        let dir = TempDir::new("sizesmissing");
        let live = dir.write("app.log", "live\n");
        let mut parts = find_parts(&live).expect("find parts");
        parts.push(Part {
            path: dir.join("vanished.log"),
            order: RotationKey::Current,
        });
        assert_eq!(total_bytes(&parts), 5);
    }

    #[test]
    fn an_empty_part_list_is_handled() {
        let dir = TempDir::new("nothing");
        assert_eq!(total_bytes(&[]), 0);
        assert_eq!(order_parts(&[]), Vec::new());

        let out = dir.join("out.log");
        let err = write_concatenated(&[], &out).expect_err("empty list");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!out.exists(), "output must not be created");
    }

    #[test]
    fn a_non_ascii_sibling_name_is_not_a_part() {
        // find_parts tests every name in the directory, and byte offsets only
        // line up with characters when every byte is ASCII. Slicing blind here
        // used to panic, which kills the app because release aborts on panic.
        for name in [
            "ab\u{65e5}\u{672c}",
            "\u{65e5}\u{672c}\u{8a9e}ab",
            "20\u{65e5}0131",
        ] {
            assert_eq!(parse_date(name), None, "{name:?} is not a date");
        }
    }

    #[test]
    fn date_only_names_order_oldest_first() {
        // A name that is nothing but a date has no separator in front of it, so
        // the day number used to be read as a rotation counter, which sorts
        // newest first and puts the joined file backwards in time.
        let paths: Vec<PathBuf> = [
            "2026-01-05.log",
            "2026-01-31.log",
            "2026-02-03.log",
            "2026-01-12.log",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let names: Vec<String> = order_parts(&paths)
            .into_iter()
            .map(|p| p.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "2026-01-05.log",
                "2026-01-12.log",
                "2026-01-31.log",
                "2026-02-03.log",
            ]
        );
    }

    #[test]
    fn keys_sort_date_then_counter_then_current() {
        let mut keys = vec![
            RotationKey::Current,
            RotationKey::Counter(-2),
            RotationKey::Stamp {
                year: 2026,
                month: 1,
                day: 31,
                seconds: 0,
            },
            RotationKey::Counter(-10),
            RotationKey::Stamp {
                year: 2025,
                month: 12,
                day: 1,
                seconds: 0,
            },
        ];
        keys.sort();
        assert_eq!(
            keys,
            [
                RotationKey::Stamp {
                    year: 2025,
                    month: 12,
                    day: 1,
                    seconds: 0,
                },
                RotationKey::Stamp {
                    year: 2026,
                    month: 1,
                    day: 31,
                    seconds: 0,
                },
                RotationKey::Counter(-10),
                RotationKey::Counter(-2),
                RotationKey::Current,
            ]
        );
    }

    // ------------------------------------------------------------------ gzip

    #[test]
    fn a_gzipped_part_joins_in_rotation_order_with_plain_ones() {
        let dir = TempDir::new("gz-set");
        dir.write("app.log", "newest\n");
        dir.write("app.log.1", "middle\n");
        dir.write_gz("app.log.2.gz", "oldest\n");

        let parts = find_parts(&dir.join("app.log")).expect("find parts");
        assert_eq!(names(&parts), ["app.log.2.gz", "app.log.1", "app.log"]);

        let out = dir.join("joined.log");
        write_concatenated(&parts, &out).expect("join");
        let body = fs::read_to_string(&out).expect("read joined");
        assert!(
            body.contains("oldest\n") && body.contains("middle\n") && body.contains("newest\n"),
            "{body}"
        );
        // Order, not just presence: the archive has to come out first.
        let (oldest, newest) = (
            body.find("oldest").expect("oldest"),
            body.find("newest").expect("newest"),
        );
        assert!(oldest < newest, "{body}");
    }

    #[test]
    fn a_lone_gzipped_log_unpacks_with_no_divider() {
        let dir = TempDir::new("gz-one");
        let part = dir.write_gz("app.log.gz", "one\ntwo\n");

        let parts = vec![Part {
            path: part,
            order: RotationKey::Current,
        }];
        let out = dir.join("out.log");
        let joined = write_concatenated(&parts, &out).expect("join");

        assert_eq!(fs::read_to_string(&out).expect("read out"), "one\ntwo\n");
        assert!(joined.headers.is_empty(), "a single part needs no divider");
    }

    #[test]
    fn a_gzipped_live_file_is_the_live_file() {
        let dir = TempDir::new("gz-live");
        dir.write_gz("app.log.gz", "newest\n");
        dir.write("app.log.1", "older\n");

        let parts = find_parts(&dir.join("app.log.gz")).expect("find parts");
        assert_eq!(names(&parts), ["app.log.1", "app.log.gz"]);
    }

    #[test]
    fn formats_that_cannot_be_unpacked_are_still_left_out() {
        let dir = TempDir::new("gz-other");
        dir.write("app.log", "live\n");
        dir.write("app.log.1.zst", "compressed\n");

        let parts = find_parts(&dir.join("app.log")).expect("find parts");
        assert_eq!(names(&parts), ["app.log"]);
    }

    #[test]
    fn total_bytes_counts_what_a_gzipped_part_unpacks_to() {
        let dir = TempDir::new("gz-size");
        // Compresses far smaller than it unpacks, so the two cannot be confused.
        let body = "the same line over and over\n".repeat(500);
        let part = dir.write_gz("app.log.1.gz", &body);
        let compressed = fs::metadata(&part).expect("stat").len();

        let parts = vec![Part {
            path: part,
            order: RotationKey::Counter(-1),
        }];
        let total = total_bytes(&parts);
        assert_eq!(total, body.len() as u64);
        assert!(total > compressed, "{total} should exceed {compressed}");
    }

    #[test]
    fn is_gzipped_reads_the_extension_either_case() {
        assert!(is_gzipped(Path::new("app.log.gz")));
        assert!(is_gzipped(Path::new("app.log.GZ")));
        assert!(is_gzipped(Path::new("app.log.gzip")));
        assert!(!is_gzipped(Path::new("app.log")));
        assert!(!is_gzipped(Path::new("app.gzip.log")));
    }
}
