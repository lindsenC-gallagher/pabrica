//! Walking a request across every open log, on a worker thread.
//!
//! The walk is a breadth-first search over ids. Round one looks for the id you
//! gave it. Every line that comes back is read for the other ids beside it, and
//! round two looks for those, and so on. That is what carries a trace from
//! CloudFront to a lambda when no single id spans the two.
//!
//! Each round searches every open file once, not once per id: the ids found so
//! far are compiled into one alternation. A round therefore costs about what a
//! single find costs, however many ids it is chasing.

use crate::parse::LogFormat;
use crate::trace::{self, Entry, Hop};
use crate::{LogFile, MatchKind, Matcher, SearchProgress};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Rounds of chaining before the walk stops.
///
/// Each round reaches one hop further out. Five covers the longest stack worth
/// following by hand, and stopping keeps a badly chosen id from dragging in the
/// whole file.
const MAX_ROUNDS: usize = 5;

/// Ids the walk will chase. Past this the seed was too common to be an id, and
/// chasing more would widen the trace rather than sharpen it.
const MAX_IDS: usize = 64;

/// Lines a trace will hold.
const MAX_ENTRIES: usize = 50_000;

/// One open log the walk can look in.
#[derive(Clone)]
pub struct Source {
    pub title: String,
    pub path: PathBuf,
    pub log: Arc<LogFile>,
    pub format: LogFormat,
}

/// What the walk found.
#[derive(Debug)]
pub struct Found {
    /// The id the walk started from.
    pub seed: String,
    /// Every id the chain reached, the seed included.
    pub ids: Vec<String>,
    pub hops: Vec<Hop>,
    pub entries: Vec<Entry>,
    /// Titles of the sources, indexed the way `Hop::source` indexes them.
    pub titles: Vec<String>,
    pub paths: Vec<PathBuf>,
    /// Rounds that actually ran, so a chain that stopped early can say so.
    pub rounds: usize,
    /// Set when a cap stopped the walk rather than the chain ending.
    pub capped: bool,
    /// How each source came to be in the trace, by source index.
    pub links: Vec<(u16, trace::Link)>,
    /// Clocks that look a whole zone offset apart, which is worth saying since
    /// it means one of the logs is being read in the wrong zone.
    pub zone_warnings: Vec<String>,
    pub micros: u64,
}

impl Found {
    /// How this source joined the trace.
    pub fn link_of(&self, source: u16) -> Option<&trace::Link> {
        self.links
            .iter()
            .find(|(at, _)| *at == source)
            .map(|(_, l)| l)
    }

    /// Whether every hop is joined by a shared id, so nothing here is a guess.
    pub fn all_certain(&self) -> bool {
        self.links.iter().all(|(_, link)| link.is_certain())
    }

    /// Where the failure came from, when there was one.
    ///
    /// The deepest failing hop rather than the first, because a failure
    /// propagates back out: a 401 raised by a lambda is logged again by the
    /// gateway and again by the edge. The last hop to report it is the one that
    /// caused it, and the one worth opening.
    pub fn failed_at(&self) -> Option<&Hop> {
        self.hops
            .iter()
            .rfind(|h| h.outcome == trace::Outcome::Failed)
    }

    /// Total time from the first line to the last.
    pub fn nanos(&self) -> i64 {
        let first = self.hops.iter().map(|h| h.first).min().unwrap_or(0);
        let last = self.hops.iter().map(|h| h.last).max().unwrap_or(0);
        (last - first).max(0)
    }
}

/// A walk in flight.
pub struct Run {
    cancel: Arc<AtomicBool>,
    round: Arc<AtomicUsize>,
    rx: Option<Receiver<Result<Found, String>>>,
    pub result: Option<Result<Found, String>>,
}

impl Run {
    /// Starts the walk from `seed` across `sources`, and returns at once.
    pub fn start(seed: String, sources: Vec<Source>) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let round = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = channel();

        let (worker_cancel, worker_round) = (cancel.clone(), round.clone());
        let spawned = std::thread::Builder::new()
            .name("timburr-trace".into())
            .spawn(move || {
                let started = std::time::Instant::now();
                let found = walk(&seed, &sources, &worker_cancel, &worker_round, started);
                let _ = tx.send(found);
            });

        Self {
            cancel,
            round,
            rx: spawned.ok().map(|_| rx),
            result: None,
        }
    }

    /// Which round the walk is on, for saying how far out it has reached.
    pub fn round(&self) -> usize {
        self.round.load(Ordering::Relaxed)
    }

    pub fn running(&self) -> bool {
        self.result.is_none()
    }

    /// Takes the outcome once the worker has one, and only once.
    pub fn poll(&mut self) -> bool {
        if self.result.is_some() {
            return false;
        }
        let Some(rx) = &self.rx else {
            self.result = Some(Err("could not start the trace thread".into()));
            return true;
        };
        match rx.try_recv() {
            Ok(found) => {
                self.result = Some(found);
                true
            }
            Err(_) => false,
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The walk itself.
fn walk(
    seed: &str,
    sources: &[Source],
    cancel: &AtomicBool,
    round_at: &AtomicUsize,
    started: std::time::Instant,
) -> Result<Found, String> {
    let seed = seed.trim();
    if seed.is_empty() {
        return Err("type an id to trace".into());
    }
    if sources.is_empty() {
        return Err("open the logs to trace across first".into());
    }

    let mut known: BTreeSet<String> = BTreeSet::new();
    let mut frontier: Vec<String> = vec![seed.to_string()];
    known.insert(seed.to_string());

    // Keyed so the same line found twice, by two ids, is one entry.
    let mut seen: BTreeSet<(u16, u32)> = BTreeSet::new();
    let mut entries: Vec<Entry> = Vec::new();
    let mut capped = false;
    let mut rounds = 0;
    // How each source joined, kept for the first link that brought it in.
    let mut links: Vec<(u16, trace::Link)> = Vec::new();

    for round in 0..MAX_ROUNDS {
        if cancel.load(Ordering::Relaxed) || frontier.is_empty() {
            break;
        }
        round_at.store(round + 1, Ordering::Relaxed);
        rounds = round + 1;

        let matcher = alternation(&frontier)?;
        let mut discovered: BTreeSet<String> = BTreeSet::new();

        for (index, source) in sources.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let progress = SearchProgress::default();
            let hits = source.log.search(&matcher, cancel, &progress);
            for line in hits.lines.iter() {
                if entries.len() >= MAX_ENTRIES {
                    capped = true;
                    break;
                }
                let Some(text) = source.log.line(*line as usize) else {
                    continue;
                };
                for id in trace::ids_of(text, source.format, trace::DEFAULT_KEYS) {
                    if !known.contains(&id) {
                        discovered.insert(id);
                    }
                }
                if seen.insert((index as u16, *line)) {
                    let (outcome, detail) = trace::outcome_of(text, source.format);
                    // Which id actually brought this source in, so the panel can
                    // say rather than leaving the user to guess.
                    if !links.iter().any(|(at, _)| *at == index as u16) {
                        if let Some(matched) = frontier.iter().find(|id| contains_id(text, id)) {
                            links.push((index as u16, trace::Link::Id(matched.clone())));
                        }
                    }
                    entries.push(Entry {
                        source: index as u16,
                        line: *line,
                        timestamp: crate::parse::detect_timestamp(text),
                        outcome,
                        detail,
                    });
                }
            }
        }

        // Room left before the id cap, so a wide round is trimmed rather than
        // the whole walk being abandoned.
        let room = MAX_IDS.saturating_sub(known.len());
        if discovered.len() > room {
            capped = true;
        }
        frontier = discovered.into_iter().take(room).collect();
        known.extend(frontier.iter().cloned());
    }

    // Nothing shared an id with these, so try the clock and the client.
    let zone_warnings = infer_missing(sources, &mut entries, &mut seen, &mut links, cancel);

    entries.sort_by_key(|e| (e.timestamp, e.source, e.line));
    let hops = trace::hops(&entries);

    Ok(Found {
        seed: seed.to_string(),
        ids: known.into_iter().collect(),
        hops,
        entries,
        titles: sources.iter().map(|s| s.title.clone()).collect(),
        paths: sources.iter().map(|s| s.path.clone()).collect(),
        rounds,
        capped,
        links,
        zone_warnings,
        micros: started.elapsed().as_micros() as u64,
    })
}

/// Whether a line carries this id, matched the way the search matched it.
fn contains_id(text: &str, id: &str) -> bool {
    text.to_ascii_lowercase().contains(&id.to_ascii_lowercase())
}

/// Brings in sources that share no id, by matching the client and the clock.
///
/// Only a unique match counts. Where a source has several candidate lines for
/// one anchor, nothing is linked, because a guess between them would be wrong
/// as often as right. Returns anything that looked like a zone mistake.
fn infer_missing(
    sources: &[Source],
    entries: &mut Vec<Entry>,
    seen: &mut BTreeSet<(u16, u32)>,
    links: &mut Vec<(u16, trace::Link)>,
    cancel: &AtomicBool,
) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();

    // The clients and moments the trace already knows about.
    let mut anchors: Vec<trace::Anchor> = Vec::new();
    let mut addresses: BTreeSet<String> = BTreeSet::new();
    for entry in entries.iter() {
        let Some(at) = entry.timestamp else { continue };
        let Some(source) = sources.get(entry.source as usize) else {
            continue;
        };
        let Some(text) = source.log.line(entry.line as usize) else {
            continue;
        };
        let found = trace::addresses_of(text, source.format);
        if found.is_empty() {
            continue;
        }
        addresses.extend(found.iter().cloned());
        anchors.push(trace::Anchor {
            timestamp: at,
            addresses: found,
        });
    }
    if anchors.is_empty() || addresses.is_empty() {
        return warnings;
    }

    let owned: Vec<String> = addresses.into_iter().collect();
    let Ok(matcher) = alternation(&owned) else {
        return warnings;
    };

    for (index, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // Only a source the ids never reached. One already in the trace is
        // joined by something certain, and should not be re-joined by a guess.
        if links.iter().any(|(at, _)| *at == index as u16) {
            continue;
        }
        let progress = SearchProgress::default();
        let hits = source.log.search(&matcher, cancel, &progress);
        let mut linked: Option<trace::Link> = None;
        let mut pending: Vec<Entry> = Vec::new();

        for line in hits.lines.iter() {
            if pending.len() >= MAX_ENTRIES {
                break;
            }
            let Some(text) = source.log.line(*line as usize) else {
                continue;
            };
            let candidate = trace::Candidate {
                line: *line,
                timestamp: crate::parse::detect_timestamp(text),
                addresses: trace::addresses_of(text, source.format),
            };
            match trace::infer_link(&anchors, &candidate, trace::INFER_WINDOW_NANOS) {
                Ok(Some(link)) => {
                    linked.get_or_insert(link);
                    let (outcome, detail) = trace::outcome_of(text, source.format);
                    pending.push(Entry {
                        source: index as u16,
                        line: *line,
                        timestamp: candidate.timestamp,
                        outcome,
                        detail,
                    });
                }
                Ok(None) => {}
                Err(message) => {
                    let note = format!("{}: {message}", source.title);
                    if !warnings.contains(&note) {
                        warnings.push(note);
                    }
                }
            }
        }

        if let Some(link) = linked {
            links.push((index as u16, link));
            for entry in pending {
                if seen.insert((entry.source, entry.line)) {
                    entries.push(entry);
                }
            }
        }
    }
    warnings
}

/// One matcher for every id a round is chasing, so the round costs one pass per
/// file rather than one per id.
fn alternation(ids: &[String]) -> Result<Matcher, String> {
    Matcher::new(&trace::alternation_pattern(ids), MatchKind::RegexNoCase)
}

#[cfg(test)]
mod tests {
    use super::{alternation, walk, Source};
    use crate::parse::LogFormat;
    use crate::trace::Outcome;
    use crate::LogFile;
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    struct TempLog(std::path::PathBuf);

    impl TempLog {
        fn new(body: &str) -> Self {
            static SEQ: AtomicU32 = AtomicU32::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "timburr-trace-test-{}-{nanos}-{seq}.log",
                std::process::id()
            ));
            fs::write(&path, body).expect("write log");
            Self(path)
        }

        fn source(&self, title: &str) -> Source {
            let log = LogFile::open(&self.0).expect("open");
            while !log.indexing_done() {
                std::thread::yield_now();
            }
            Source {
                title: title.to_string(),
                path: self.0.clone(),
                log: Arc::new(log),
                format: LogFormat::Plain,
            }
        }
    }

    impl Drop for TempLog {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn run(seed: &str, sources: &[Source]) -> super::Found {
        walk(
            seed,
            sources,
            &AtomicBool::new(false),
            &AtomicUsize::new(0),
            Instant::now(),
        )
        .expect("a trace")
    }

    #[test]
    fn a_chain_reaches_a_hop_that_shares_no_id_with_the_seed() {
        // The edge knows id A. The middle logs A and B together. The far end
        // only ever knows B, so only chaining can reach it.
        let edge = TempLog::new(
            "2026-01-01T00:00:00Z INFO x-amz-cf-id=AAAA1111bbbb status=200\n\
             2026-01-01T00:00:09Z INFO unrelated line\n",
        );
        let middle = TempLog::new(
            "2026-01-01T00:00:01Z INFO x-amz-cf-id=AAAA1111bbbb requestId=CCCC3333dddd\n",
        );
        let far =
            TempLog::new("2026-01-01T00:00:02Z ERROR requestId=CCCC3333dddd failed to log in\n");

        let sources = [
            edge.source("cloudfront"),
            middle.source("api-gateway"),
            far.source("login-lambda"),
        ];
        let found = run("AAAA1111bbbb", &sources);

        assert_eq!(found.hops.len(), 3, "{:?}", found.titles);
        assert_eq!(
            found.hops.iter().map(|h| h.source).collect::<Vec<_>>(),
            [0, 1, 2],
            "hops should come back in visit order"
        );
        assert!(found.ids.contains(&"CCCC3333dddd".to_string()));
        assert_eq!(found.rounds, 2);
    }

    /// The chain the whole feature exists for, over the shapes these services
    /// actually write.
    ///
    /// CloudFront knows only its own `x-edge-request-id`. The WAF line is the
    /// one that carries both that and the API Gateway `requestId`. API Gateway
    /// carries its own id and the X-Ray trace id. The lambda knows only the
    /// trace id, so reaching it takes three links.
    #[test]
    fn a_four_hop_aws_chain_is_followed_end_to_end() {
        const CF_ID: &str = "bd6bKiDRx7ETxe6R0pPnnRsrY1BZBM4ppVGGik7CS6CYX2OwqvYI4w==";
        const GW_ID: &str = "Qk1sLFGHhcwEJfQ2xsPqRt";
        const TRACE_ID: &str = "Root=1-68a2b3c4-1122334455667788";

        let cloudfront = TempLog::new(&format!(
            "#Version: 1.0\n\
             #Fields: date time x-edge-location sc-status cs-uri-stem x-edge-request-id\n\
             2026-08-18\t01:49:49\tAKL53-P3\t401\t/api/session\t{CF_ID}\n"
        ));
        let waf = TempLog::new(&format!(
            r#"{{"timestamp":"2026-08-18T01:49:49.100Z","action":"ALLOW","x-amz-cf-id":"{CF_ID}","requestId":"{GW_ID}"}}"#
        ));
        let apigw = TempLog::new(&format!(
            "2026-08-18T01:49:49.200Z INFO requestId={GW_ID} x-amzn-trace-id={TRACE_ID} status=200\n"
        ));
        let lambda = TempLog::new(&format!(
            "2026-08-18T01:49:49.350Z ERROR x-amzn-trace-id={TRACE_ID} login rejected status=401\n"
        ));

        // CloudFront is W3C, so its columns have to be read as such.
        let mut cf = cloudfront.source("cloudfront");
        let body = std::fs::read_to_string(&cloudfront.0).expect("read");
        let sample: Vec<&str> = body.lines().take(8).collect();
        cf.format = crate::parse::detect_format(&sample);
        assert!(
            matches!(cf.format, LogFormat::W3c(_)),
            "the CloudFront file should read as W3C, got {:?}",
            cf.format
        );

        let sources = [
            cf,
            waf.source("waf"),
            apigw.source("api-gateway"),
            lambda.source("login-lambda"),
        ];
        let found = run(CF_ID, &sources);

        assert_eq!(
            found.hops.iter().map(|h| h.source).collect::<Vec<_>>(),
            [0, 1, 2, 3],
            "every hop should be reached, in visit order"
        );
        assert_eq!(found.rounds, 3, "three links to cross four hops");
        assert!(found.ids.contains(&GW_ID.to_string()));
        assert!(found.ids.contains(&TRACE_ID.to_string()));

        // The lambda is where it failed, and that is what the waterfall reddens.
        // The status is reported rather than the level, being the more useful
        // of the two when both are on the line.
        let failed = found.failed_at().expect("a failing hop");
        assert_eq!(failed.source, 3);
        assert_eq!(failed.detail.as_deref(), Some("401"));
    }

    /// The gap the real stack has today: CloudFront and the WAF share
    /// `x-amz-cf-id`, and API Gateway shares nothing with either, because its
    /// access log records only its own `requestId` and X-Ray is off. The
    /// gateway is reached on the client address and the clock instead, and is
    /// marked as a guess.
    #[test]
    fn a_hop_sharing_no_id_is_reached_on_the_client_and_the_clock() {
        const CF_ID: &str = "bd6bKiDRx7ETxe6R0pPnnRsrY1BZBM4ppVGGik7CS6CYX2OwqvYI4w==";
        const CLIENT: &str = "203.184.33.3";

        let cloudfront = TempLog::new(&format!(
            "#Version: 1.0\n\
             #Fields: date time c-ip cs-uri-stem sc-status x-edge-request-id\n\
             2026-09-18\t00:40:22\t{CLIENT}\t/api/session\t200\t{CF_ID}\n"
        ));
        let waf = TempLog::new(&format!(
            r#"{{"timestamp":1789692022189,"action":"ALLOW","x-amz-cf-id":"{CF_ID}","clientIp":"{CLIENT}"}}"#
        ));
        // Exactly what API Gateway writes: its own id, no cf id, xray off.
        let apigw = TempLog::new(
            "  {\t\"requestTime\": \"18/Sep/2026:00:40:22 +0000\",\t\
             \"requestId\": \"cee4455d-acb7-48a7-8b4b-1bce138b489f\",\t\
             \"status\": 200,\t\"xrayTraceId\": \"-\",\t\"ip\": \"203.184.33.3\"}\n",
        );

        let mut cf = cloudfront.source("cloudfront");
        let body = std::fs::read_to_string(&cloudfront.0).expect("read");
        let sample: Vec<&str> = body.lines().take(8).collect();
        cf.format = crate::parse::detect_format(&sample);

        let sources = [cf, waf.source("waf"), apigw.source("api-gateway")];
        let found = run(CF_ID, &sources);

        // Every hop is reached. Not asserted in order, because CloudFront and
        // the gateway both stamp to the second and land on the same one, so
        // which comes first is a tie broken by source rather than by time.
        let mut reached: Vec<u16> = found.hops.iter().map(|h| h.source).collect();
        reached.sort_unstable();
        assert_eq!(
            reached,
            [0, 1, 2],
            "the gateway should be reached even sharing no id"
        );
        // The first two are certain, the gateway is not.
        assert!(found.link_of(1).expect("a waf link").is_certain());
        let gateway = found.link_of(2).expect("a gateway link");
        assert!(!gateway.is_certain(), "{}", gateway.describe());
        assert!(
            gateway.describe().contains("inferred"),
            "{}",
            gateway.describe()
        );
        assert!(
            gateway.describe().contains(CLIENT),
            "{}",
            gateway.describe()
        );
        assert!(!found.all_certain());
        assert!(found.zone_warnings.is_empty(), "{:?}", found.zone_warnings);
    }

    #[test]
    fn a_log_read_in_the_wrong_zone_is_reported_rather_than_linked() {
        const CLIENT: &str = "203.184.33.3";
        // The same request, but the second log's clock reads 13 hours out
        // because its stamps carry no zone and are not UTC.
        let edge = TempLog::new(&format!(
            "2026-09-18T00:40:22Z INFO req=AAAA1111bbbb ip={CLIENT} status=200\n"
        ));
        let other = TempLog::new(&format!(
            "2026-09-18T13:40:22Z INFO handled request ip={CLIENT} status=200\n"
        ));

        let found = run(
            "AAAA1111bbbb",
            &[edge.source("edge"), other.source("mystery")],
        );

        // Not linked, and the reason is said out loud.
        assert_eq!(found.hops.len(), 1, "the far log must not be linked");
        assert!(
            found
                .zone_warnings
                .iter()
                .any(|w| w.contains("780 minutes")),
            "{:?}",
            found.zone_warnings
        );
    }

    #[test]
    fn the_failing_hop_is_the_one_that_reported_a_failure() {
        let edge = TempLog::new("2026-01-01T00:00:00Z INFO req=AAAA1111bbbb status=200\n");
        let far = TempLog::new("2026-01-01T00:00:02Z INFO req=AAAA1111bbbb status=401\n");
        let sources = [edge.source("edge"), far.source("auth")];

        let found = run("AAAA1111bbbb", &sources);
        let failed = found.failed_at().expect("a failing hop");
        assert_eq!(failed.source, 1);
        assert_eq!(failed.detail.as_deref(), Some("401"));
        assert_eq!(found.hops[0].outcome, Outcome::Ok);
    }

    #[test]
    fn lines_not_carrying_the_id_are_left_out() {
        let log = TempLog::new(
            "2026-01-01T00:00:00Z INFO req=AAAA1111bbbb wanted\n\
             2026-01-01T00:00:01Z INFO req=ZZZZ9999yyyy not wanted\n",
        );
        let found = run("AAAA1111bbbb", &[log.source("one")]);
        assert_eq!(found.entries.len(), 1);
        assert_eq!(found.entries[0].line, 0);
    }

    #[test]
    fn a_seed_that_appears_nowhere_finds_nothing() {
        let log = TempLog::new("2026-01-01T00:00:00Z INFO req=AAAA1111bbbb\n");
        let found = run("NOTHINGLIKEIT123", &[log.source("one")]);
        assert!(found.hops.is_empty());
        assert!(found.entries.is_empty());
    }

    #[test]
    fn the_total_span_runs_from_the_first_line_to_the_last() {
        let edge = TempLog::new("2026-01-01T00:00:00Z INFO req=AAAA1111bbbb\n");
        let far = TempLog::new("2026-01-01T00:00:05Z INFO req=AAAA1111bbbb\n");
        let found = run("AAAA1111bbbb", &[edge.source("a"), far.source("b")]);
        assert_eq!(found.nanos(), 5 * 1_000_000_000);
    }

    #[test]
    fn one_line_found_by_two_ids_is_recorded_once() {
        let log =
            TempLog::new("2026-01-01T00:00:00Z INFO req=AAAA1111bbbb requestId=CCCC3333dddd\n");
        let found = run("AAAA1111bbbb", &[log.source("one")]);
        assert_eq!(found.entries.len(), 1);
    }

    #[test]
    fn an_empty_seed_is_refused() {
        let log = TempLog::new("anything\n");
        let err = walk(
            "   ",
            &[log.source("one")],
            &AtomicBool::new(false),
            &AtomicUsize::new(0),
            Instant::now(),
        )
        .unwrap_err();
        assert!(err.contains("type an id"), "{err}");
    }

    #[test]
    fn a_regex_special_character_in_an_id_is_escaped() {
        // A CloudFront id ends in `==`, and `+` is a regex repeat.
        let matcher = alternation(&["a+b==".to_string()]).expect("a matcher");
        assert!(matcher.is_match(b"x-amz-cf-id=a+b== rest"));
        assert!(!matcher.is_match(b"aaab== rest"));
    }

    #[test]
    fn a_cancelled_walk_gives_back_what_it_had() {
        let log = TempLog::new("2026-01-01T00:00:00Z INFO req=AAAA1111bbbb\n");
        let found = walk(
            "AAAA1111bbbb",
            &[log.source("one")],
            &AtomicBool::new(true),
            &AtomicUsize::new(0),
            Instant::now(),
        )
        .expect("a trace");
        assert!(found.entries.is_empty());
    }
}
