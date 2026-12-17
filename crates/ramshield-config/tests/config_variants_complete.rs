//! Config-variant completeness gate: every `config*.toml` in the workspace
//! root must parse as a full `Config` and pass `validate()`. Until now the
//! per-variant field completeness was verified by hand (C-20261217-03
//! follow-up); this test gates it.
//!
//! Variants are derived from config.baseline.toml with surgical overrides —
//! a variant that drops a field (or sets it out of validator range) fails
//! here instead of surprising an operator at boot.

use ramshield_config::Config;
use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    // crates/ramshield-config -> crates -> workspace root
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crate sits two levels under the workspace root")
        .to_path_buf()
}

#[test]
fn every_config_variant_parses_and_validates() {
    let root = workspace_root();
    let mut checked = 0;
    let mut entries = std::fs::read_dir(&root)
        .expect("workspace root readable")
        .collect::<Result<Vec<_>, _>>()
        .expect("read_dir entries");
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("config") && name.ends_with(".toml")) {
            continue;
        }
        let text = std::fs::read_to_string(entry.path())
            .unwrap_or_else(|e| panic!("{name} must be readable: {e}"));
        let config: Config = toml::from_str(&text)
            .unwrap_or_else(|e| panic!("{name} must parse as a full Config: {e}"));
        // Templates intentionally ship unusable credentials and must be edited
        // by the installer/operator before validate() can pass (F-52,
        // RS-AUD-009). config.prod.toml is gitignored since dedbce5c, so the
        // working-tree copy is the operator's own — once its IPC key is filled
        // in it validates, and only its credential-guard rejection is pinned
        // (C-20261217-08). config.baseline.toml still ships, so it must fail.
        match (name.as_str(), config.validate()) {
            ("config.baseline.toml", Err(e))
                if e.to_string().contains("well-known default admin key") => {}
            ("config.baseline.toml", _) => {
                panic!("config.baseline.toml must fail validate() on its default-admin-key guard")
            }
            ("config.prod.toml", Ok(())) => {}
            ("config.prod.toml", Err(e))
                if e.to_string()
                    .contains("require_auth=true but auth_keys is empty") => {}
            ("config.prod.toml", Err(e)) => {
                panic!("config.prod.toml must pass validate() or fail on its credential guard: {e}")
            }
            (_, Ok(())) => {}
            (_, Err(e)) => panic!("{name} must pass validate(): {e}"),
        }
        checked += 1;
    }
    assert!(
        checked >= 5,
        "expected the shipped config variants to exist and be checked, got {checked}"
    );
}

#[test]
fn every_config_variant_carries_the_forecasting_fields() {
    // The forecasting knobs are the fields variants historically drifted on
    // (added post-hoc to baseline, hand-copied to variants). Gate all six.
    let fields = [
        "ewma_alpha",
        "hw_beta",
        "hw_gamma",
        "seasonality_period",
        "anomaly_zscore",
        "min_entropy",
    ];
    let root = workspace_root();
    for entry in std::fs::read_dir(&root).expect("workspace root readable") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("config") && name.ends_with(".toml")) {
            continue;
        }
        let text = std::fs::read_to_string(entry.path()).expect("readable");
        for field in fields {
            assert!(
                text.contains(field),
                "{name} is missing the forecasting field `{field}` — variants are \
                 derived from config.baseline.toml with complete sections only"
            );
        }
    }
}
