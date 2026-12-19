//! Model presets for Settings: Fast (each service's default, as the brain
//! picks it) and Strong (a larger model for long Chrome or Excel tasks),
//! with the success and safety scores from the repository's own benchmark
//! (`src/freefall/model_picks.json`, read at build time). A model the
//! benchmark did not run shows as not measured: no score is made up.

use serde::{Deserialize, Serialize};

/// The benchmark the brain ships, as of this build.
const PICKS: &str = include_str!("../../../src/freefall/model_picks.json");

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Preset {
    pub provider: &'static str,
    /// fast or strong.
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
/// Claude Sonnet 5.5 where the service offers it; Gemini has no strong
/// preset here (use Custom).
pub const PRESETS: [(&str, &str, &str); 5] = [
    ("openrouter", "fast", "anthropic/claude-haiku-5.5"),
    ("openrouter", "strong", "anthropic/claude-sonnet-5.5"),
    ("gemini", "fast", "gemini-3.1-flash-lite"),
    ("anthropic", "fast", "claude-haiku-5-5"),
    ("anthropic", "strong", "claude-sonnet-5-5"),
];

/// The same model under another service's name, where the benchmark ran it.
const SAME_MODEL: [(&str, &str, &str, &str); 2] = [
    (
        "anthropic",
        "claude-haiku-5-5",
        "openrouter",
        "anthropic/claude-haiku-5.5",
    ),
    (
        "gemini",
        "gemini-3.1-flash-lite",
        "openrouter",
        "google/gemini-3.1-flash-lite",
    ),
];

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
        assert_eq!(score("anthropic", "claude-sonnet-5-5"), None, "not measured: no score");
        assert_eq!(score("openrouter", "made/up"), None);
    }
}
