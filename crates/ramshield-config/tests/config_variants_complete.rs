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
        // Templates (baseline, prod) intentionally ship unusable credentials
        // and must be edited by the installer/operator before validate() can
        // pass — validate() rejecting them is the designed fail-closed
        // behavior (F-52, RS-AUD-009). Pin the guard each template must trip
        // so a structural/range defect in a template still fails this gate
        // (a content-marker heuristic misclassified min/xdp as templates).
        let template_guard = match name.as_str() {
            "config.baseline.toml" => Some("well-known default admin key"),
            "config.prod.toml" => Some("require_auth=true but auth_keys is empty"),
            _ => None,
        };
        match (config.validate(), template_guard) {
            (Ok(()), None) => {}
            (Err(e), Some(guard)) if e.to_string().contains(guard) => {}
            (Err(e), _) => panic!("{name} must pass validate(): {e}"),
            (Ok(()), Some(_)) => {
                panic!("{name} is a template and must fail validate() on its credential guard")
            }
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
