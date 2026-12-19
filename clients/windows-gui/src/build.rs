//! This app's build: the engine source it was built with (`build.rs`) and
//! what it needs of its engine.

/// The build id of `src/freefall` at compile time, or "unknown".
pub const BUILD_ID: &str = env!("FREEFALL_BUILD_ID");

/// Engine capabilities this app relies on.
pub const NEEDS: [&str; 4] = ["instant.ar", "resolve.win_roles", "progress", "speech.audio_in"];

/// Set to 1 to run with any engine anyway (it is logged); for debugging only.
pub const ALLOW_MISMATCH_ENV: &str = "FREEFALL_ALLOW_ENGINE_MISMATCH";

/// What a run checks its engine against; None when this build cannot tell
/// (built outside the repo) or the user allowed any engine.
pub fn expect() -> Option<freefall_client_core::engine::Expect> {
    expect_with(BUILD_ID, std::env::var(ALLOW_MISMATCH_ENV).is_ok_and(|v| v == "1"))
}

fn expect_with(id: &str, allow_any: bool) -> Option<freefall_client_core::engine::Expect> {
    (id != "unknown" && !allow_any).then(|| freefall_client_core::engine::Expect {
        build_id: id.to_string(),
        capabilities: NEEDS.iter().map(|c| c.to_string()).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_id_is_this_repos_engine_source() {
        let pkg = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/freefall");
        assert_eq!(BUILD_ID, freefall_client_core::build_id::of_package(&pkg).unwrap());
        assert_eq!(BUILD_ID.len(), freefall_client_core::build_id::LEN);
    }

    #[test]
    fn no_check_when_the_build_cannot_tell_or_the_user_allowed_any() {
        assert!(expect_with("unknown", false).is_none());
        assert!(expect_with("abcdef012345", true).is_none());
        let e = expect_with("abcdef012345", false).unwrap();
        assert_eq!(e.capabilities.len(), 4);
    }
}
