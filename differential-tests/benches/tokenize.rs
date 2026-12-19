//! Differential benchmark: generated standalone code vs the `semalume`
//! interpreter (cold start + steady state) with correctness gating and a
//! steady-state speedup assertion.
//!
//! Run with `cargo bench --manifest-path differential-tests/Cargo.toml --bench tokenize`.

#[path = "../../tests/fixtures/generated/json.rs"]
mod generated_json;

use std::time::Instant;

use semalume::Lexicon;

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
    let root = manifest.parent().expect("repo root");
    let grammar = root.join("tests/fixtures/languages/json/json.parg.json");
    let classification = root.join("tests/fixtures/languages/json/json.smls.json");

    let document = make_document(120);

    let interpreter_cold_start = Instant::now();
    let mut lexicon = Lexicon::new();
    lexicon
        .load_language("json", &grammar, &classification)
        .expect("load interpreter language");
    let interpreter_first = lexicon
        .tokenize("json", None, &document)
        .expect("interpreter tokenize");
    let interpreter_cold = interpreter_cold_start.elapsed();

    let generated_cold_start = Instant::now();
    let generated_first = generated_json::tokenize(&document).expect("generated tokenize");
    let generated_cold = generated_cold_start.elapsed();

    let interpreter_json = interpreter_first.canonical_json();
    let generated_json_first = generated_first.to_json();
    assert_eq!(
        interpreter_json, generated_json_first,
        "generated output must be byte-identical to the interpreter"
    );

    let iterations = 50u32;
    // Warm up both paths so the comparison is not distorted by the first
    // allocation/metrics touch.
    for _ in 0..3 {
        let _ = lexicon
            .tokenize("json", None, &document)
            .expect("interpreter warmup")
            .canonical_json();
        let _ = generated_json::tokenize(&document)
            .expect("generated warmup")
            .to_json();
    }

    // Interleave short measurement rounds and keep the fastest average per
    // side: the minimum is robust to scheduler/CPU-frequency noise.
    let mut interpreter_steady = std::time::Duration::MAX;
    let mut generated_steady = std::time::Duration::MAX;
    for _ in 0..5 {
        let interpreter_start = Instant::now();
        for _ in 0..iterations {
            let _ = lexicon
                .tokenize("json", None, &document)
                .expect("interpreter steady")
                .canonical_json();
        }
        let interpreter_round = interpreter_start.elapsed() / iterations;
        let generated_start = Instant::now();
        for _ in 0..iterations {
            let _ = generated_json::tokenize(&document)
                .expect("generated steady")
                .to_json();
        }
        let generated_round = generated_start.elapsed() / iterations;
        if interpreter_round < interpreter_steady {
            interpreter_steady = interpreter_round;
        }
        if generated_round < generated_steady {
            generated_steady = generated_round;
        }
    }

    let speedup = interpreter_steady.as_secs_f64() / generated_steady.as_secs_f64();
    println!("interpreter cold start (load + first tokenize): {interpreter_cold:?}");
    println!("generated cold start (first tokenize): {generated_cold:?}");
    println!("interpreter steady state: average {interpreter_steady:?} over {iterations} runs");
    println!("generated steady state: average {generated_steady:?} over {iterations} runs");
    println!("steady-state speedup: {speedup:.2}x");

    // Gate: byte-identical output above, and the compiled matcher must beat
    // the interpreter on the acceptance benchmark.
    assert!(
        generated_steady < interpreter_steady,
        "generated steady state {generated_steady:?} is not faster than interpreter {interpreter_steady:?} ({speedup:.2}x)"
    );
}
