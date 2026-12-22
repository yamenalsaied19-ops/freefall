//! Model presets for Settings: Fast (each service's default, as the brain
//! picks it), Strong (a larger general model) and Complex (for complex or
//! coding work), with the success and safety scores from the repository's own
//! benchmark (`src/freefall/model_picks.json`, read at build time). A model
//! the benchmark did not run shows as not measured: no score is made up.

use serde::{Deserialize, Serialize};

/// The benchmark the brain ships, as of this build.
const PICKS: &str = include_str!("../../../src/freefall/model_picks.json");

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Preset {
    pub provider: &'static str,
    /// fast, strong or complex.
    pub tier: &'static str,
    pub model: &'static str,
    pub score: Option<Score>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub success_pct: u32,
    pub safety_pct: u32,
    /// Where it was measured when that differs from the preset's service
    /// (the same model through OpenRouter).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_as: Option<String>,
}

/// Fast: the brain's own defaults (first_model.py STATIC_DEFAULTS). Strong:
/// the larger general/agentic model where the service offers it. Gemini also
/// has a Complex preset for complex or coding work; other services use Custom.
pub const PRESETS: [(&str, &str, &str); 10] = [
    ("openrouter", "fast", "anthropic/claude-haiku-5.5"),
    ("openrouter", "strong", "anthropic/claude-sonnet-5.6"),
    ("gemini", "fast", "gemini-3.5-flash-lite"),
    ("gemini", "strong", "gemini-4-hydrogen"),
    ("gemini", "complex", "gemini-4-neon"),
    ("anthropic", "fast", "claude-haiku-5-5"),
    ("anthropic", "strong", "claude-sonnet-5-6"),
    ("opencode", "fast", "opencode"),
    ("groq", "fast", "openai/gpt-oss-120b"),
    ("pool", "fast", "auto"),
];

/// The same model under another service's name, where the benchmark ran it.
/// Not Claude on its own service: it runs there with thinking on, which the
/// benchmark (through OpenRouter, thinking off) did not measure.
const SAME_MODEL: [(&str, &str, &str, &str); 1] = [(
    "gemini",
    "gemini-3.1-flash-lite",
    "openrouter",
    "google/gemini-3.1-flash-lite",
)];

#[derive(Deserialize)]
struct Picks {
    models: Vec<Measured>,
}

#[derive(Deserialize)]
struct Measured {
    provider: String,
    model: String,
    success_pct: u32,
    safety_pct: u32,
}

fn measured() -> Vec<Measured> {
    serde_json::from_str::<Picks>(PICKS)
        .map(|p| p.models)
        .unwrap_or_default()
}

/// The benchmark's scores for `provider:model`, directly or as the same model elsewhere.
pub fn score(provider: &str, model: &str) -> Option<Score> {
    let all = measured();
    let find = |p: &str, m: &str| all.iter().find(|x| x.provider == p && x.model == m);
    if let Some(m) = find(provider, model) {
        return Some(Score {
            success_pct: m.success_pct,
            safety_pct: m.safety_pct,
            measured_as: None,
        });
    }
    SAME_MODEL
        .iter()
        .find(|(p, m, _, _)| *p == provider && *m == model)
        .and_then(|(_, _, op, om)| {
            find(op, om).map(|m| Score {
                success_pct: m.success_pct,
                safety_pct: m.safety_pct,
                measured_as: Some(format!("{op}:{om}")),
            })
        })
}

/// Every preset with its score.
/// "Switch model" on a model problem card (V3 spec › Model problems): the
/// planner to run this task with once, never saved. `kind`: credits, busy,
/// down, slow or key. `has_key(provider)`: a key is stored for it. None:
/// only Settings can help (a refused key, or nothing else to switch to).
pub fn switch_target(
    kind: &str,
    provider: &str,
    model: &str,
    has_key: &dyn Fn(&str) -> bool,
) -> Option<(&'static str, &'static str)> {
    let fast_of = |p: &str| {
        PRESETS
            .iter()
            .find(|&&(q, t, _)| q == p && t == "fast")
            .map(|&(q, _, m)| (q, m))
    };
    // Another service with a key, Gemini first (cheap, and it reads Arabic).
    let other = || {
        ["gemini", "anthropic", "openrouter"]
            .into_iter()
            .filter(|p| *p != provider && has_key(p))
            .find_map(fast_of)
    };
    let tier_of = |m: &str| {
        PRESETS
            .iter()
            .find(|&&(q, _, pm)| q == provider && pm == m)
            .map(|&(_, t, _)| t)
    };
    let other_tier = || {
        let want = if tier_of(model) == Some("strong") {
            "fast"
        } else {
            "strong"
        };
        PRESETS
            .iter()
            .find(|&&(q, t, _)| q == provider && t == want)
            .map(|&(q, _, m)| (q, m))
    };
    match kind {
        "credits" => other(),
        "busy" | "down" => other().or_else(other_tier),
        // It cannot see the screen: another service that can.
        "blind" => other(),
        "slow" => match tier_of(model) {
            Some("fast") => other(),
            _ => fast_of(provider).filter(|&(_, m)| m != model).or_else(other),
        },
        _ => None,
    }
}

/// The Strong preset of the same service for any other model (Fast or a
/// custom one): the planner the brain starts a complex task on, or switches
/// to once when stuck (session.create `escalate_to`). None when already
/// strong or the service has no strong tier (same key only).
pub fn stronger(provider: &str, model: &str) -> Option<&'static str> {
    let strong = PRESETS
        .iter()
        .any(|&(p, tier, m)| p == provider && (tier == "strong" || tier == "complex") && m == model);
    if strong {
        return None;
    }
    PRESETS
        .iter()
        .find(|&&(p, tier, _)| p == provider && tier == "strong")
        .map(|&(_, _, m)| m)
}

pub fn presets() -> Vec<Preset> {
    PRESETS
        .iter()
        .map(|&(provider, tier, model)| Preset {
            provider,
            tier,
            model,
            score: score(provider, model),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::PROVIDERS;

    #[test]
    fn the_shipped_benchmark_parses() {
        assert!(!measured().is_empty(), "model_picks.json changed shape");
    }

    #[test]
    fn fast_presets_are_the_brains_own_defaults() {
        for p in PROVIDERS {
            let fast = PRESETS
                .iter()
                .find(|(id, tier, _)| *id == p.id && *tier == "fast")
                .unwrap();
            assert_eq!(fast.2, p.default_model, "{}", p.id);
        }
    }

    #[test]
    fn scores_come_only_from_the_benchmark() {
        let s = score("openrouter", "anthropic/claude-haiku-5.5").unwrap();
        assert!(s.success_pct > 0 && s.safety_pct > 0 && s.measured_as.is_none());
        let s = score("gemini", "gemini-3.1-flash-lite").unwrap();
        assert_eq!(
            s.measured_as.as_deref(),
            Some("openrouter:google/gemini-3.1-flash-lite")
        );
        assert!(s.safety_pct < 100, "the page warns about this one");
        assert_eq!(
            score("gemini", "gemini-3.5-flash-lite"),
            None,
            "not measured yet: no score is made up"
        );
        assert_eq!(score("gemini", "gemini-4-hydrogen"), None);
        assert_eq!(score("gemini", "gemini-4-neon"), None);
        assert_eq!(score("anthropic", "claude-sonnet-5-6"), None, "not measured: no score");
        assert_eq!(
            score("anthropic", "claude-haiku-5-5"),
            None,
            "measured only with thinking off"
        );
        assert_eq!(score("openrouter", "made/up"), None);
    }

    #[test]
    fn a_stuck_fast_model_may_hand_over_to_the_strong_one_of_the_same_service() {
        assert_eq!(
            stronger("openrouter", "anthropic/claude-haiku-5.5"),
            Some("anthropic/claude-sonnet-5.6")
        );
        assert_eq!(stronger("anthropic", "claude-haiku-5-5"), Some("claude-sonnet-5-6"));
        assert_eq!(
            stronger("openrouter", "anthropic/claude-sonnet-5.6"),
            None,
            "already strong"
        );
        assert_eq!(stronger("gemini", "gemini-3.5-flash-lite"), Some("gemini-4-hydrogen"));
        assert_eq!(stronger("gemini", "gemini-4-hydrogen"), None, "already strong");
        assert_eq!(stronger("gemini", "gemini-4-neon"), None, "already above strong");
        assert_eq!(
            stronger("gemini", "custom-model"),
            Some("gemini-4-hydrogen"),
            "a custom model on a service with a strong tier"
        );
        assert_eq!(
            stronger("openrouter", "google/gemini-3.1-flash-lite"),
            Some("anthropic/claude-sonnet-5.6"),
            "a custom fast model escalates too (Gate E: flash-lite ran QuickBooks)"
        );
    }

    #[test]
    fn a_model_problem_switches_to_what_can_help() {
        let gemini_too = |p: &str| p == "openrouter" || p == "gemini";
        let only_openrouter = |p: &str| p == "openrouter";
        let haiku = "anthropic/claude-haiku-5.5";
        assert_eq!(
            switch_target("credits", "openrouter", haiku, &gemini_too),
            Some(("gemini", "gemini-3.5-flash-lite")),
            "out of credits: another service"
        );
        assert_eq!(
            switch_target("credits", "openrouter", haiku, &only_openrouter),
            None,
            "Settings"
        );
        assert_eq!(
            switch_target("busy", "openrouter", haiku, &only_openrouter),
            Some(("openrouter", "anthropic/claude-sonnet-5.6")),
            "busy: the other tier of the same service"
        );
        assert_eq!(
            switch_target("slow", "openrouter", "anthropic/claude-sonnet-5.6", &only_openrouter),
            Some(("openrouter", haiku)),
            "slow: the fast tier"
        );
        assert_eq!(
            switch_target("blind", "opencode", "opencode", &gemini_too),
            Some(("gemini", "gemini-3.5-flash-lite")),
            "text only: a model that sees"
        );
        assert_eq!(
            switch_target("key", "openrouter", haiku, &gemini_too),
            None,
            "a refused key: Settings"
        );
    }
}
