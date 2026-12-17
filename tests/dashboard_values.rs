//! F-31, F-39, F-40, F-46, F-47: the dashboard must show the numbers the
//! daemon actually has.
//!
//! - F-31: the SSE writer stored the rates under `drops_total_pps`,
//!   `ingest_total_pps` and `shed_total_pps`, but the readouts read
//!   `drops_pps`, `ingest_pps` and `shed_pps`. `fmt` returns `'0'` for an
//!   undefined key, so every rate on the page was 0 at any traffic - the
//!   headline KPIs and the overview rows.
//! - F-39: the "Drops vs Ingress" chart pushed a literal 0 for drops, so
//!   the red series stayed glued to the axis.
//! - F-40: the "Blocklist" row compared a lifetime counter with a
//!   hardcoded capacity, so it pinned at 100% after 102,400 lifetime
//!   blocks.
//! - F-46: the pipeline stage bars mixed units - a flush count against
//!   an IP count, and a current gauge against cumulative counters.
//! - F-47: the quarantine table hardcoded `CRITICAL` and `Tier 3 (XDP)`
//!   for every row while the record carries a real reason.
//!
//! The JavaScript has no test harness in this repo, so the guard reads
//! the shipped page and the stream payload and pins what they must not
//! say.

use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{rel} must be readable: {e}"))
}

const PAGE: &str = "src/dashboard/static/index.html";

#[test]
fn the_rate_readouts_use_the_keys_the_stream_writes() {
    let html = read(PAGE);
    // The writer: dSlots[k+'_pps'] with k in {drops_total, ingest_total, ...}.
    for key in ["drops_total_pps", "ingest_total_pps", "shed_total_pps"] {
        assert!(
            html.contains(&format!("dSlots.{key}")),
            "the rate readout must read dSlots.{key}, the key the stream writes"
        );
    }
    for stale in ["dSlots.drops_pps", "dSlots.ingest_pps", "dSlots.shed_pps"] {
        assert!(
            !html.contains(stale),
            "{stale} is never written by the stream writer, so the readout would always be 0"
        );
    }
    // The EWMA table must use the same key names the writer uses.
    assert!(
        html.contains("drops_total_pps: 0"),
        "the EWMA table must key the rates the writer produces"
    );
}

#[test]
fn the_chart_plots_the_real_drop_rate() {
    let html = read(PAGE);
    assert!(
        !html.contains("pushTelemetry(0,"),
        "the chart must not push a literal 0 for drops"
    );
    assert!(
        html.contains("pushTelemetry(dSlots.drops_total_pps||0"),
        "the chart must push the stream's drop rate"
    );
}

#[test]
fn the_blocklist_row_is_not_a_lifetime_counter_over_a_capacity() {
    let html = read(PAGE);
    assert!(
        !html.contains("od-blcap').textContent=fmt(snap.blocked_total,0)+' / '"),
        "the blocklist row must not divide a lifetime counter by a capacity"
    );
    assert!(
        html.contains("Blocks (lifetime)"),
        "the row must be labelled as what it shows"
    );
}

#[test]
fn the_quarantine_table_does_not_fabricate_the_severity_and_the_tier() {
    let html = read(PAGE);
    assert!(
        !html.contains("'CRITICAL'"),
        "the quarantine table must not hardcode the severity"
    );
    assert!(
        !html.contains("'Tier 3 (XDP)'"),
        "the quarantine table must not hardcode the tier"
    );
    assert!(
        html.contains("b.reason||'-'"),
        "the severity column must show the record's reason"
    );
}

#[test]
fn the_pipeline_stages_do_not_mix_units() {
    let dashboard = read("src/dashboard/mod.rs");
    // The cold stage's ingress was a flush count (pipeline.batched) while
    // its drops were an IP count; the detection stage added a current
    // gauge (pipeline.merged) to cumulative counters.
    assert!(
        !dashboard.contains("\"ingress\":snapshot.pipeline.batched"),
        "the cold stage's ingress must be an IP count, not a flush count"
    );
    assert!(
        !dashboard.contains("snapshot.pipeline.merged"),
        "a current gauge must not be added to the cumulative stage counters"
    );
}

/// Field-mapping guard: every leaf field the SSE payload emits must be
/// consumed by the shipped page's JS (`$('...')` wiring reads it), except
/// the entries in the explicit SKIP set (internal-only or rendered via
/// fallbacks). Catches payload/UI drift the way readme_claims catches
/// README drift: a new payload key with no UI consumer fails here.
#[test]
fn every_stream_payload_field_is_consumed_by_the_page() {
    let page = read(PAGE);
    // (section, field) leaf pairs emitted by the SSE payload.
    let emitted: &[(&str, &str)] = &[
        ("xdp", "v4_drops_total"),
        ("xdp", "v6_drops_total"),
        ("xdp", "wire_pass_total"),
        ("xdp", "parse_fails_total"),
        ("xdp", "apply_failures_total"),
        ("xdp", "active"),
        ("xdp", "map_capacity"),
        ("ipc", "ingest_total"),
        ("ipc", "rejected_total"),
        ("ipc", "frames_rejected_total"),
        ("ipc", "shed_total"),
        ("ipc", "active_connections"),
        ("ipc", "ring_depth"),
        ("ipc", "ring_capacity"),
        ("detection", "promotions_total"),
        ("detection", "cold_skipped_total"),
        ("detection", "blocks_total"),
        ("detection", "blocks_detection"),
        ("detection", "capacity_exceeded_total"),
        ("detection", "capacity_refused_ips_total"),
        ("detection", "subnet_blocks"),
        ("detection", "forecast_blocks"),
        ("system", "cpu_pct"),
        ("system", "rss_mb"),
        ("system", "total_ram_mb"),
        ("system", "store_ram_bytes"),
        ("system", "store_ram_limit_mb"),
        ("system", "ram_pct"),
        ("system", "ips_tracked"),
        ("durability", "wal_lsn"),
        ("durability", "pending_expirations"),
        ("health", "is_healthy"),
        ("health", "health_reason"),
        ("health", "xdp_active"),
        ("health", "xdp_configured"),
        ("health", "protection_state"),
        ("health", "native_capture_workers_running"),
        ("health", "native_capture_worker_failures"),
    ];
    let mut unconsumed = Vec::new();
    for (section, field) in emitted {
        // consumed = the JS binds the field name (or the field is rendered
        // through a documented fallback path). We accept a field as consumed
        // when the page references it ANYWHERE in its script — this is the
        // same guard style the page's own tests use (grep the shipped text).
        let needle = field;
        let consumed = page.contains(needle);
        // SKIP: fields intentionally not surfaced (documented, not silent).
        let skip = matches!(
            *section,
            "xdp" if *field == "active" // snapshot-derived, drives cluster badge via health
        ) || (*section == "system" && *field == "total_ram_mb"); // RSS+limit shown; total host RAM is context only
        if !consumed && !skip {
            unconsumed.push(format!("{section}.{field}"));
        }
    }
    assert!(
        unconsumed.is_empty(),
        "SSE payload fields with no UI consumer (map them or add to the SKIP set with a reason): {unconsumed:?}"
    );
}
