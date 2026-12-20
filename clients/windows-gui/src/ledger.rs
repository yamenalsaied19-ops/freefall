//! What tasks cost and how they ended, kept on this PC beside the settings:
//! `spend.json` (dollars a day, 90 days) and `history.json` (the last 200
//! receipts). The drawer's Budget, Receipts and History read them.
//!
//! Dollars come from the engine (`usage` on a finished task): reported by
//! the service, estimated from a price list, or unknown. Unknown cost is
//! counted as tokens, never as a guessed amount. The AED figure is the USD
//! amount at the dirham's peg (3.6725), shown with "~".

use std::collections::BTreeMap;
use std::path::Path;

use freefall_client_core::protocol::TaskUsage;
use serde::{Deserialize, Serialize};

/// Days of spend kept.
pub const KEEP_DAYS: usize = 90;
/// Receipts kept.
pub const KEEP_RECEIPTS: usize = 200;
/// The dirham's peg to the dollar.
pub const AED_PER_USD: f64 = 3.6725;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Day {
    pub usd: f64,
    /// Some of the day's cost was estimated from a price list.
    #[serde(default)]
    pub estimated: bool,
    /// Tokens of tasks whose cost is unknown.
    #[serde(default)]
    pub unpriced_tokens: u64,
    #[serde(default)]
    pub tasks: u32,
    #[serde(default)]
    pub by_model: BTreeMap<String, f64>,
}

/// Dollars by day ("YYYY-MM-DD").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    pub days: BTreeMap<String, Day>,
}

impl Ledger {
    pub fn load(path: &Path) -> Ledger {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        write_atomic(path, &serde_json::to_vec_pretty(self).unwrap_or_default())
    }

    /// Add a finished task's use to `date`; older days beyond KEEP_DAYS go.
    /// Live's spend as it comes (live.usage): added to the day without
    /// counting a task.
    pub fn add_cost(&mut self, date: &str, model: &str, usd: f64) {
        if !(usd.is_finite() && usd > 0.0) {
            return;
        }
        let d = self.days.entry(date.to_string()).or_default();
        d.usd += usd;
        *d.by_model.entry(model_name(model)).or_default() += usd;
    }

    pub fn add(&mut self, date: &str, u: &TaskUsage) {
        let d = self.days.entry(date.to_string()).or_default();
        d.tasks += 1;
        match u.cost_usd {
            Some(c) if c.is_finite() && c >= 0.0 => {
                d.usd += c;
                d.estimated |= u.estimated;
                *d.by_model.entry(model_name(&u.model)).or_default() += c;
            }
            _ => d.unpriced_tokens += u.input_tokens + u.output_tokens,
        }
        while self.days.len() > KEEP_DAYS {
            let first = self.days.keys().next().cloned();
            if let Some(k) = first {
                self.days.remove(&k);
            }
        }
    }

    pub fn day(&self, date: &str) -> Day {
        self.days.get(date).cloned().unwrap_or_default()
    }
}

/// "openrouter:anthropic/claude-haiku-5.5" -> "claude-haiku-5.5".
pub fn model_name(spec: &str) -> String {
    let s = spec.split_once(':').map_or(spec, |(_, rest)| rest);
    s.rsplit('/').next().unwrap_or(s).to_string()
}

/// How a task ended, for the drawer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    /// Local time it started, "YYYY-MM-DD HH:MM".
    pub at: String,
    pub mode: String,
    pub title: String,
    /// "done", "stopped" or "failed" ("answered" comes with Pass C).
    pub outcome: String,
    /// Why it did not finish, in the app's words.
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub turns: u32,
    #[serde(default)]
    pub seconds: u32,
    #[serde(default)]
    pub usage: Option<TaskUsage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    pub receipts: Vec<Receipt>,
}

impl History {
    pub fn load(path: &Path) -> History {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        write_atomic(path, &serde_json::to_vec_pretty(self).unwrap_or_default())
    }

    /// Newest first; at most KEEP_RECEIPTS.
    pub fn push(&mut self, r: Receipt) {
        self.receipts.insert(0, r);
        self.receipts.truncate(KEEP_RECEIPTS);
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// The Budget as the page shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Budget {
    pub today_usd: f64,
    pub today_aed: f64,
    pub cap_usd: f64,
    pub estimated: bool,
    pub unpriced_tokens: u64,
    pub tasks: u32,
    /// Show "~AED" beside dollars.
    pub aed: bool,
    pub by_model: Vec<(String, f64)>,
    /// The last 7 days, oldest first: (date, usd).
    pub week: Vec<(String, f64)>,
}

/// `today` is "YYYY-MM-DD"; `days_before(today, n)` gives earlier dates.
pub fn budget(l: &Ledger, today: &str, cap_usd: f64, aed: bool, days_before: impl Fn(&str, i64) -> String) -> Budget {
    let d = l.day(today);
    let mut by_model: Vec<(String, f64)> = d.by_model.iter().map(|(k, v)| (k.clone(), *v)).collect();
    by_model.sort_by(|a, b| b.1.total_cmp(&a.1));
    let week = (0..7)
        .rev()
        .map(|i| {
            let date = days_before(today, i);
            let usd = l.day(&date).usd;
            (date, usd)
        })
        .collect();
    Budget {
        today_usd: d.usd,
        today_aed: d.usd * AED_PER_USD,
        cap_usd,
        estimated: d.estimated,
        unpriced_tokens: d.unpriced_tokens,
        tasks: d.tasks,
        aed,
        by_model,
        week,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(cost: Option<f64>, estimated: bool) -> TaskUsage {
        TaskUsage {
            model: "openrouter:anthropic/claude-haiku-5.5".into(),
            calls: 3,
            input_tokens: 9000,
            output_tokens: 600,
            cost_usd: cost,
            estimated,
        }
    }

    fn before(d: &str, n: i64) -> String {
        format!("{d}-{n}")
    }

    #[test]
    fn spend_adds_up_by_day_and_model_and_unknown_cost_stays_tokens() {
        let mut l = Ledger::default();
        l.add("2026-12-19", &usage(Some(0.012), false));
        l.add("2026-12-19", &usage(Some(0.008), true));
        l.add("2026-12-19", &usage(None, false));
        let d = l.day("2026-12-19");
        assert!((d.usd - 0.02).abs() < 1e-12);
        assert!(d.estimated);
        assert_eq!(d.unpriced_tokens, 9600);
        assert_eq!(d.tasks, 3);
        assert!((d.by_model["claude-haiku-5.5"] - 0.02).abs() < 1e-12);
        let b = budget(&l, "2026-12-19", 3.0, true, before);
        assert!((b.today_aed - 0.02 * 3.6725).abs() < 1e-12);
        assert_eq!(b.week.len(), 7);
        assert_eq!(b.week.last().unwrap().0, "2026-12-19-0", "oldest first, today last");
    }

    #[test]
    fn days_and_receipts_are_capped_and_survive_a_save() {
        let mut l = Ledger::default();
        for i in 0..(KEEP_DAYS + 5) {
            l.add(&format!("2026-{:03}", i), &usage(Some(0.001), false));
        }
        assert_eq!(l.days.len(), KEEP_DAYS);
        assert!(!l.days.contains_key("2026-000"), "the oldest go first");
        let dir = std::env::temp_dir().join(format!("ff-ledger-{}", std::process::id()));
        let path = dir.join("spend.json");
        l.save(&path).unwrap();
        assert_eq!(Ledger::load(&path), l);
        let mut h = History::default();
        for i in 0..(KEEP_RECEIPTS + 3) {
            h.push(Receipt {
                at: format!("{i}"),
                mode: "plan".into(),
                title: "t".into(),
                outcome: "done".into(),
                detail: None,
                turns: 1,
                seconds: 2,
                usage: None,
            });
        }
        assert_eq!(h.receipts.len(), KEEP_RECEIPTS);
        assert_eq!(h.receipts[0].at, format!("{}", KEEP_RECEIPTS + 2), "newest first");
        h.save(&dir.join("history.json")).unwrap();
        assert_eq!(History::load(&dir.join("history.json")), h);
        assert_eq!(Ledger::load(&dir.join("missing.json")), Ledger::default());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(model_name("gemini:gemini-3.5-flash"), "gemini-3.5-flash");
    }
}
