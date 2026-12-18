//! Generated-runtime benchmark (std-only, no test harness dependency).
//!
//! Measures codegen cold generation, first-call ("cold start") generated
//! tokenization, and steady-state generated tokenization on a synthetic JSON
//! document. Run with `cargo bench --bench tokenize`.

#[path = "../tests/fixtures/generated/json.rs"]
mod generated_json;

use std::time::Instant;

use semalume_codegen::{generate, load_request};

fn make_document(entries: usize) -> String {
    let mut out = String::from("{\n  \"items\": [");
    for index in 0..entries {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!(
            "{{\"id\": {index}, \"name\": \"item-{index}\", \"flags\": [true, false, null], \"score\": {index}.5}}"
        ));
    }
    out.push_str("]\n}\n");
    out
}

fn main() {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let grammar = manifest.join("tests/fixtures/languages/json/json.parg.json");
    let classification = manifest.join("tests/fixtures/languages/json/json.smls.json");
    let request = load_request(&grammar, &classification, Some("json"), None, false)
        .expect("load json request");

    let codegen_start = Instant::now();
    let generated_source = generate(&request).expect("generate json");
    let codegen_time = codegen_start.elapsed();

    let document = make_document(120);
    let cold_start = Instant::now();
    let first = generated_json::tokenize(&document).expect("first tokenize");
    let cold_time = cold_start.elapsed();

    let iterations = 25u32;
    let steady_start = Instant::now();
    let mut last_json = String::new();
    for _ in 0..iterations {
        let stream = generated_json::tokenize(&document).expect("steady tokenize");
        last_json = stream.to_json();
    }
    let steady_total = steady_start.elapsed();
    let steady_average = steady_total / iterations;
    assert_eq!(first.to_json(), last_json, "output must be deterministic");

    // Correctness gate: total coverage and non-empty stream.
    let mut cursor = 0usize;
    for token in &first.tokens {
        assert_eq!(token.offset, cursor, "tokens must cover the input");
        cursor += token.length;
    }
    assert_eq!(
        cursor,
        document.len(),
        "tokens must cover the complete input"
    );
    assert!(!first.tokens.is_empty());

    println!(
        "codegen generate (json): {codegen_time:?} ({} bytes)",
        generated_source.len()
    );
    println!(
        "generated cold start: {cold_time:?} ({} tokens)",
        first.tokens.len()
    );
    println!(
        "generated steady state: average {steady_average:?} over {iterations} runs ({} bytes/run)",
        document.len()
    );
}
