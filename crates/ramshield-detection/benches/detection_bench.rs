/// A-037 Core benchmarks and regression budgets for ramshield-detection.
/// Establishes reproducible baselines for detection operations under load.
use criterion::{Criterion, criterion_group, criterion_main};
use ramshield_detection::rate_tracker::pulse_tracker_step;

/// Benchmark rate tracker pulse observation - measures throughput
fn bench_rate_tracker_pulse(c: &mut Criterion) {
    let mut group = c.benchmark_group("rate_tracker_pulse");
    group.bench_function("observe", |b| {
        b.iter(|| {
            let _ = pulse_tracker_step(0, 0, 1_000_000_000, false, 150, 100);
        });
    });
    group.finish();
}

/// Benchmark rate tracker threshold decision - measures step throughput
fn bench_rate_tracker_can_emit(c: &mut Criterion) {
    let mut group = c.benchmark_group("rate_tracker_can_emit");
    group.bench_function("can_emit_pulse", |b| {
        b.iter(|| {
            let _ = pulse_tracker_step(150, 1_000_000_000, 2_000_000_000, false, 100, 100);
        });
    });
    group.finish();
}

criterion_group!(
    detection_benches,
    bench_rate_tracker_pulse,
    bench_rate_tracker_can_emit
);
criterion_main!(detection_benches);
