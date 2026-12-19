//! Freefall's log: one file a day, `gui-YYYYMMDD.log`, in
//! `%LOCALAPPDATA%\Freefall\logs`. Lifecycle facts only (windows shown and
//! where, the hotkey, the engine's path and build, the microphone, why a
//! task ended): never keys, typed text or transcripts, and anything that
//! looks like a key is masked before it is written.
//!
//! Files older than `KEEP_DAYS` are deleted when the log opens; a day stops
//! at `MAX_BYTES` with one line saying so. Logging never fails a caller.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const KEEP_DAYS: i64 = 7;
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;

/// A local date and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub milli: u32,
}

impl Stamp {
    fn file_name(&self) -> String {
        format!("gui-{:04}{:02}{:02}.log", self.year, self.month, self.day)
    }

    fn text(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.milli
        )
    }
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01.
pub fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400 + i64::from(m <= 2)) as i32, m, d)
}

/// Now, in local time on Windows (UTC elsewhere: tests and Linux builds).
pub fn now() -> Stamp {
    #[cfg(windows)]
    {
        // SAFETY: fills a SYSTEMTIME.
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        Stamp {
            year: i32::from(t.wYear),
            month: u32::from(t.wMonth),
            day: u32::from(t.wDay),
            hour: u32::from(t.wHour),
            minute: u32::from(t.wMinute),
            second: u32::from(t.wSecond),
            milli: u32::from(t.wMilliseconds),
        }
    }
    #[cfg(not(windows))]
    {
        let d = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let secs = d.as_secs() as i64;
        let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
        let s = secs.rem_euclid(86_400) as u32;
        Stamp {
            year,
            month,
            day,
            hour: s / 3600,
            minute: s / 60 % 60,
            second: s % 60,
            milli: d.subsec_millis(),
        }
    }
}

/// Mask what looks like a secret: API keys (`sk-…`, `AIza…`, `ghp_…`,
/// `xox…`), bearer tokens, and long unbroken runs of key characters.
pub fn scrub(line: &str) -> String {
    const PREFIXES: [&str; 6] = ["sk-", "sk_", "AIza", "ghp_", "xox", "or-"];
    let mut out = String::with_capacity(line.len());
    let mut after_bearer = false;
    for (i, word) in line.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let core = word.trim_matches(|c: char| "\"'(),;:[]{}<>".contains(c));
        let keyish = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
        let secret = !core.is_empty()
            && keyish(core)
            && (after_bearer
                || (PREFIXES.iter().any(|p| core.starts_with(p)) && core.len() >= 12)
                || (core.len() >= 32
                    && core.chars().any(|c| c.is_ascii_digit())
                    && core.chars().any(|c| c.is_ascii_alphabetic())));
        after_bearer = core.eq_ignore_ascii_case("bearer");
        if secret {
            out.push_str(&word.replace(core, "[masked]"));
        } else {
            out.push_str(word);
        }
    }
    out
}

/// Whether a log file name is older than `today` by more than KEEP_DAYS.
fn expired(name: &str, today: &Stamp) -> bool {
    let Some(d) = name.strip_prefix("gui-").and_then(|n| n.strip_suffix(".log")) else {
        return false;
    };
    if d.len() != 8 || !d.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let (y, m, dd) = (
        d[..4].parse().unwrap_or(0),
        d[4..6].parse().unwrap_or(0),
        d[6..].parse().unwrap_or(0),
    );
    days_from_civil(today.year, today.month, today.day) - days_from_civil(y, m, dd) > KEEP_DAYS
}

struct Log {
    dir: PathBuf,
    full_noted: Option<String>,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// The log folder under `%LOCALAPPDATA%`.
pub fn default_dir(local_app_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    local_app_data.map(|d| PathBuf::from(d).join("Freefall").join("logs"))
}

/// Start logging into `dir` (created if missing); old days are deleted.
pub fn init(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let today = now();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if expired(&e.file_name().to_string_lossy(), &today) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    if let Ok(mut l) = LOG.lock() {
        *l = Some(Log {
            dir: dir.to_path_buf(),
            full_noted: None,
        });
    }
}

/// The file today's lines go to, once `init` ran.
pub fn current_file() -> Option<PathBuf> {
    let l = LOG.lock().ok()?;
    l.as_ref().map(|l| l.dir.join(now().file_name()))
}

/// Write one line: `<local time> [area] message`, scrubbed.
pub fn line(area: &str, message: &str) {
    let Ok(mut guard) = LOG.lock() else { return };
    let Some(log) = guard.as_mut() else { return };
    let t = now();
    let name = t.file_name();
    let path = log.dir.join(&name);
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let text = if size >= MAX_BYTES {
        if log.full_noted.as_deref() == Some(name.as_str()) {
            return;
        }
        log.full_noted = Some(name);
        format!(
            "{} [log] full for today ({} MB): later lines are dropped\n",
            t.text(),
            MAX_BYTES / 1024 / 1024
        )
    } else {
        let one_line = message.replace(['\r', '\n'], " ");
        format!("{} [{area}] {}\n", t.text(), scrub(&one_line))
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        for (y, m, d) in [(1970, 1, 1), (2000, 2, 29), (2026, 12, 19), (2027, 1, 1), (2100, 3, 1)] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        assert_eq!(days_from_civil(1970, 1, 2), 1);
        assert_eq!(days_from_civil(2027, 1, 1) - days_from_civil(2026, 12, 25), 7);
    }

    #[test]
    fn keys_and_tokens_are_masked_and_the_rest_is_kept() {
        let s = scrub("key sk-or-v1-abcdefghijklmnop0123 and AIzaSyA1234567890abcd, Bearer abc.def-ghi");
        assert!(
            !s.contains("abcdefghijklmnop") && !s.contains("SyA123") && !s.contains("abc.def"),
            "{s}"
        );
        assert_eq!(s.matches("[masked]").count(), 3, "{s}");
        let plain = "island shown at (1184, 6, 162, 36) scale=1.50 monitor=\\\\.\\DISPLAY1 build_id=e032ac2d18c8";
        assert_eq!(scrub(plain), plain, "ids and coordinates stay");
    }

    #[test]
    fn old_days_expire_and_other_files_stay() {
        let today = Stamp {
            year: 2026,
            month: 12,
            day: 19,
            hour: 0,
            minute: 0,
            second: 0,
            milli: 0,
        };
        assert!(expired("gui-20261211.log", &today));
        assert!(!expired("gui-20261212.log", &today), "7 days are kept");
        assert!(!expired("gui-20261219.log", &today));
        assert!(!expired("notes.txt", &today));
        assert!(!expired("gui-2026121.log", &today));
    }

    #[test]
    fn lines_go_to_todays_file() {
        let dir = std::env::temp_dir().join(format!("ff-diag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gui-20000101.log"), "old").unwrap();
        init(&dir);
        assert!(!dir.join("gui-20000101.log").exists(), "old days deleted at init");
        line("test", "hello\nworld sk-abcdefghijklmnop");
        let text = std::fs::read_to_string(current_file().unwrap()).unwrap();
        assert!(text.contains("[test] hello world [masked]"), "{text}");
        assert_eq!(text.lines().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
