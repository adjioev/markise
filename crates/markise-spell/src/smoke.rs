//! The platform smoke tests' skips, told apart from passes (issue #301). CI runs these tests
//! again with `--nocapture` and turns each SKIPPED line into a warning (`.github/workflows/ci.yml`).

/// A smoke test did not run: says so in the log, and fails on CI (`CI` set, as GitHub
/// Actions sets it) when `required`: the runners have that dictionary, so a skip there is
/// a broken check, not a missing dictionary.
pub(crate) fn skipped(test: &str, why: &str, required: bool) {
    eprintln!("markise-spell smoke SKIPPED {test}: {why}");
    if required && std::env::var_os("CI").is_some() {
        panic!("{test}: {why}, but CI runners have it (ADR 0028)");
    }
}
