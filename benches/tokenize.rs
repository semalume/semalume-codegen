//! Plan-generation benchmark (std-only, no test harness dependency).
//!
//! Measures canonical compiled-plan generation time and output size for the
//! JSON fixture. Run with `cargo bench --bench tokenize`.

use std::time::Instant;

use semalume_codegen::{generate, load_request};
use serde_json::Value;

fn main() {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let grammar = manifest.join("tests/fixtures/languages/json/json.parg.json");
    let classification = manifest.join("tests/fixtures/languages/json/json.smls.json");
    let request = load_request(&grammar, &classification, Some("json"), None, false)
        .expect("load json request");

    let codegen_start = Instant::now();
    let plan = generate(&request).expect("generate json plan");
    let codegen_time = codegen_start.elapsed();

    let value: Value = serde_json::from_str(&plan).expect("plan is valid JSON");
    assert_eq!(value["kind"], "semalume.compiled-plan");
    assert_eq!(value["main_language"], "json");
    assert_eq!(
        value["checksum"],
        semalume_codegen::canonical::checksum(&value, &["checksum"]),
        "plan checksum must match canonical content"
    );

    let iterations = 25u32;
    let steady_start = Instant::now();
    let mut last = String::new();
    for _ in 0..iterations {
        last = generate(&request).expect("steady generate");
    }
    let steady_total = steady_start.elapsed();
    let steady_average = steady_total / iterations;
    assert_eq!(plan, last, "output must be deterministic");

    println!(
        "codegen generate (json): {codegen_time:?} ({} bytes)",
        plan.len()
    );
    println!(
        "codegen steady state: average {steady_average:?} over {iterations} runs ({} bytes/run)",
        plan.len()
    );
}
