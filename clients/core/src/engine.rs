//! The engine compatibility check: the app and its engine (the brain) must
//! come from the same source. The engine reports its build id and
//! capabilities in session.created; an app that knows its own build id
//! refuses a different one with one sentence and a fix, instead of running
//! a task on an engine that lacks what the app relies on.

use crate::protocol::SessionCreated;

/// What this app expects of its engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expect {
    /// The app's build id (`build_id.rs`).
    pub build_id: String,
    /// Capabilities the app relies on.
    pub capabilities: Vec<String>,
}

/// What the app tells the user to do about a mismatch.
pub const FIX: &str = "Reinstall Freefall, or from the repo run scripts\\dev-windows.ps1.";

/// Ok when `created` is the engine `want` describes; else the sentence the
/// user sees.
pub fn check(created: &SessionCreated, want: &Expect) -> Result<(), String> {
    let Some(have) = created.build_id.as_deref() else {
        return Err(format!(
            "Freefall's engine is older than this app (it reports no build id). {FIX}"
        ));
    };
    if have != want.build_id {
        return Err(format!(
            "Freefall's engine (build {have}) does not match this app (build {}). {FIX}",
            want.build_id
        ));
    }
    let caps = created.capabilities.as_deref().unwrap_or_default();
    let missing: Vec<&str> = want
        .capabilities
        .iter()
        .filter(|c| !caps.iter().any(|h| h == *c))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Freefall's engine lacks {} that this app needs. {FIX}",
            missing.join(", ")
        ));
    }
    Ok(())
}

/// One line for the log: where the engine came from and its build.
pub fn describe(created: &SessionCreated) -> String {
    format!(
        "engine source={} build_id={} version={}",
        created.engine_source.as_deref().unwrap_or("unknown"),
        created.build_id.as_deref().unwrap_or("none"),
        created.engine_version.as_deref().unwrap_or("unknown"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn created(build: Option<&str>, caps: &[&str]) -> SessionCreated {
        SessionCreated {
            session: "s_1".into(),
            brain: "freefall/0.2".into(),
            build_id: build.map(String::from),
            capabilities: Some(caps.iter().map(|c| c.to_string()).collect()),
            engine_source: Some("dev".into()),
            engine_version: Some("0.3.0".into()),
            ..Default::default()
        }
    }

    fn want() -> Expect {
        Expect {
            build_id: "abcdef012345".into(),
            capabilities: vec!["instant.ar".into(), "progress".into()],
        }
    }

    #[test]
    fn the_same_build_with_every_capability_passes() {
        assert_eq!(
            check(
                &created(Some("abcdef012345"), &["progress", "instant.ar", "x"]),
                &want()
            ),
            Ok(())
        );
        assert_eq!(
            describe(&created(Some("abcdef012345"), &[])),
            "engine source=dev build_id=abcdef012345 version=0.3.0"
        );
    }

    #[test]
    fn an_old_engine_another_build_or_a_missing_capability_is_refused_with_a_fix() {
        let old = SessionCreated {
            session: "s".into(),
            brain: "freefall/0.2".into(),
            ..Default::default()
        };
        let e = check(&old, &want()).unwrap_err();
        assert!(
            e.contains("older than this app") && e.contains("dev-windows.ps1"),
            "{e}"
        );
        let e = check(&created(Some("999999999999"), &["instant.ar", "progress"]), &want()).unwrap_err();
        assert!(
            e.contains("build 999999999999") && e.contains("build abcdef012345"),
            "{e}"
        );
        let e = check(&created(Some("abcdef012345"), &["progress"]), &want()).unwrap_err();
        assert!(e.contains("lacks instant.ar"), "{e}");
    }
}
