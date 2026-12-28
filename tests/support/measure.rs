//! How a measurement reports its numbers: for people, and as one line of JSON
//! that `experiments/run_benchmarks.py` collects.

use std::time::Duration;

use serde_json::json;

/// Print the samples of one quantity in milliseconds, in the order taken. The
/// name stays the same from run to run and has the size of the fixture.
pub fn millis(name: &str, samples: &[f64]) {
    assert!(!samples.is_empty(), "{name} was not measured");
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    // On a line of its own: the test runner leaves the first one unfinished.
    println!(
        "\n{name}: median {:.3} ms, {:.3} to {:.3} ms, {} samples",
        sorted[(sorted.len() - 1) / 2],
        sorted[0],
        sorted[sorted.len() - 1],
        sorted.len()
    );
    println!(
        "MEASURE {}",
        json!({"name": name, "unit": "ms", "samples": samples})
    );
}

pub fn times(name: &str, samples: &[Duration]) {
    let samples: Vec<f64> = samples.iter().map(|time| ms(*time)).collect();
    millis(name, &samples);
}

pub fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}
