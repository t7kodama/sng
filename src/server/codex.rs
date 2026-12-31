//! Which conversation a Codex session is having. Codex tells nobody, but it keeps a record
//! of every conversation: its folder, and the moment of its first message.
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The clocks of files and processes are not that exact.
const SLACK: u64 = 3;
/// Between the first message and the moment we see Codex at work.
const REACTION: u64 = 5;

/// A Codex on one of our screens. Times are seconds since 1970.
#[derive(Clone, Debug)]
pub struct Seat {
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub started: u64,
    /// When it was seen to begin working.
    pub turns: Vec<u64>,
    pub known: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    One(String),
    /// Something has been said, but it is not clear by whom.
    Unclear,
}

struct Record {
    id: String,
    first: u64,
    changed: SystemTime,
}

/// Finds the conversation of every seat. `None` where nothing is new.
pub fn find(seats: &[Seat]) -> Vec<Option<Found>> {
    let mut known: Vec<Option<String>> = seats.iter().map(|s| s.known.clone()).collect();
    let mut out = vec![None; seats.len()];
    for (i, s) in seats.iter().enumerate() {
        let company: Vec<usize> = (0..seats.len()).filter(|j| seats[*j].cwd == s.cwd && seats[*j].home == s.home).collect();
        if company.len() > 1 && s.known.is_some() {
            continue; // what is settled stays settled
        }
        let mut records = records(s);
        if company.len() == 1 {
            // After `/new` there are several, all of them its own.
            records.sort_by_key(|r| r.changed);
            out[i] = records.pop().map(|r| Found::One(r.id)).filter(|f| !matches!(f, Found::One(id) if s.known.as_ref() == Some(id)));
            continue;
        }
        records.retain(|r| !known.iter().flatten().any(|k| *k == r.id));
        if records.is_empty() {
            continue;
        }
        // The record is written with the first message, and then its writer goes to work.
        let began = |j: usize, r: &Record| known[j].is_none() && r.first + SLACK >= seats[j].started && seats[j].turns.iter().any(|t| t.abs_diff(r.first) <= REACTION);
        let own = records.iter().find(|r| began(i, r) && company.iter().filter(|j| began(**j, r)).count() == 1);
        out[i] = Some(own.map_or(Found::Unclear, |r| Found::One(r.id.clone())));
        if let Some(Found::One(id)) = &out[i] {
            known[i] = Some(id.clone());
        }
    }
    out
}

/// Conversations begun in the folder since this Codex was started.
fn records(s: &Seat) -> Vec<Record> {
    let limit = UNIX_EPOCH + Duration::from_secs(s.started.saturating_sub(SLACK));
    let mut out = Vec::new();
    for f in days(&s.home.join("sessions"), s.started).iter().flat_map(|d| files(d)) {
        let Ok(changed) = f.metadata().and_then(|m| m.modified()) else { continue };
        if changed < limit || f.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        if let Some((id, place, first)) = head(&f) {
            if first + SLACK >= s.started && same(&place, &s.cwd) {
                out.push(Record { id, first, changed });
            }
        }
    }
    out
}

fn files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect()
}

/// The folders `YYYY/MM/DD` that can hold conversations begun since then. They go by local
/// time, so look a day further.
fn days(sessions: &Path, since: u64) -> Vec<PathBuf> {
    let from = date((since / 86_400).saturating_sub(1));
    let number = |p: &Path| p.file_name().and_then(|n| n.to_str()).and_then(|n| n.parse::<u32>().ok());
    let mut out = Vec::new();
    for y in files(sessions) {
        for m in files(&y) {
            for d in files(&m) {
                if let (Some(y), Some(m), Some(n)) = (number(&y), number(&m), number(&d)) {
                    if (y, m, n) >= from {
                        out.push(d);
                    }
                }
            }
        }
    }
    out
}

/// Id, folder and time of the first message, from the first line of a record.
fn head(file: &Path) -> Option<(String, PathBuf, u64)> {
    let mut line = String::new();
    BufReader::new(std::fs::File::open(file).ok()?.take(4 << 20)).read_line(&mut line).ok()?;
    let v: serde_json::Value = serde_json::from_str(&line).ok()?;
    let p = &v["payload"];
    Some((p["id"].as_str()?.to_string(), PathBuf::from(p["cwd"].as_str()?), seconds(v["timestamp"].as_str()?)?))
}

fn same(a: &Path, b: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or(p.to_path_buf());
    a == b || real(a) == real(b)
}

/// Year, month and day of a day since 1970.
fn date(day: u64) -> (u32, u32, u32) {
    let z = day as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((yoe + era * 400 + (m <= 2) as i64) as u32, m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

/// Seconds since 1970 of a time like `2026-12-31T03:20:13.002Z`.
fn seconds(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, min, sec) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + min * 60 + sec).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_go_both_ways() {
        assert_eq!(seconds("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(seconds("2026-12-31T03:20:13.002Z"), Some(1_798_687_213));
        assert_eq!(seconds("2024-02-29T00:00:00Z"), Some(1_709_164_800));
        assert_eq!(seconds("garbage"), None);
        for day in [0u64, 59, 60, 19_782, 20_818, 40_000] {
            let (y, m, d) = date(day);
            assert_eq!(seconds(&format!("{y:04}-{m:02}-{d:02}T00:00:00Z")), Some(day * 86_400));
        }
    }

    struct Home(tempfile::TempDir, u64);
    impl Home {
        fn new() -> Home {
            Home(tempfile::tempdir().unwrap(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() - 5000)
        }
        /// A record as Codex 0.180.0 begins it, with the first message after so many seconds.
        fn record(&self, id: &str, cwd: &str, after: i64) {
            let at = self.1.saturating_add_signed(after);
            let (y, m, d) = date(at / 86_400);
            let s = at % 86_400;
            let time = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.401Z", s / 3600, s / 60 % 60, s % 60);
            let dir = self.0.path().join(format!("sessions/{y:04}/{m:02}/{d:02}"));
            std::fs::create_dir_all(&dir).unwrap();
            // The time in the payload is that of the opened window, which says little.
            let line = format!(r#"{{"timestamp":"{time}","ordinal":0,"type":"session_meta","payload":{{"session_id":"{id}","id":"{id}","timestamp":"2020-01-01T00:00:00Z","cwd":"{cwd}","originator":"codex-tui"}}}}"#);
            std::fs::write(dir.join(format!("rollout-{id}.jsonl")), line + "\n{}\n").unwrap();
        }
        fn seat(&self, cwd: &str, started: u64, turns: &[u64], known: Option<&str>) -> Seat {
            let at = |t: &u64| self.1 + t;
            Seat { home: self.0.path().into(), cwd: cwd.into(), started: at(&started), turns: turns.iter().map(at).collect(), known: known.map(String::from) }
        }
    }
    fn one(id: &str) -> Option<Found> {
        Some(Found::One(id.into()))
    }

    #[test]
    fn alone_in_its_folder_the_latest_is_its_own() {
        let h = Home::new();
        let s = h.seat("/p", 0, &[], None);
        assert_eq!(find(std::slice::from_ref(&s)), [None], "nothing has been said");
        h.record("yesterday", "/p", -90_000);
        h.record("elsewhere", "/q", 1);
        assert_eq!(find(std::slice::from_ref(&s)), [None]);
        h.record("first", "/p", 300);
        assert_eq!(find(std::slice::from_ref(&s)), [one("first")]);
        assert_eq!(find(&[h.seat("/p", 0, &[], Some("first"))]), [None], "nothing new");
        std::thread::sleep(Duration::from_millis(30));
        h.record("after-new", "/p", 600);
        assert_eq!(find(&[h.seat("/p", 0, &[], Some("first"))]), [one("after-new")]);
    }

    #[test]
    fn of_two_in_a_folder_the_one_that_went_to_work_has_spoken() {
        let h = Home::new();
        h.record("a", "/p", 60);
        let two = |a: &[u64], b: &[u64], ka, kb| [h.seat("/p", 0, a, ka), h.seat("/p", 6, b, kb)];
        assert_eq!(find(&two(&[61], &[], None, None))[0], one("a"));
        // Until the other one says something, too.
        assert_eq!(find(&two(&[61], &[], Some("a"), None)), [None, None]);
        h.record("b", "/p", 70);
        assert_eq!(find(&two(&[61], &[72], Some("a"), None)), [None, one("b")]);
        // Even when both are news at the same time, each gets its own.
        assert_eq!(find(&two(&[61], &[72], None, None)), [one("a"), one("b")]);
        assert_eq!(find(&two(&[72], &[61], None, None)), [one("b"), one("a")]);
    }

    #[test]
    fn it_does_not_guess() {
        let h = Home::new();
        h.record("a", "/p", 60);
        let both = [h.seat("/p", 0, &[60], None), h.seat("/p", 0, &[62], None)];
        assert_eq!(find(&both), [Some(Found::Unclear), Some(Found::Unclear)], "both started to work");
        let none = [h.seat("/p", 0, &[], None), h.seat("/p", 0, &[400], None)];
        assert_eq!(find(&none), [Some(Found::Unclear), Some(Found::Unclear)], "someone outside, perhaps");
        assert_eq!(find(&[h.seat("/p", 0, &[], None), h.seat("/q", 0, &[], None)]), [one("a"), None]);
    }
}
