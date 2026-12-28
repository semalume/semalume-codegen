//! Differential benchmark: canonical compiled plan executed by the `semalume`
//! shared runtime vs the `semalume` interpreter (cold start + steady state)
//! with correctness gating and a steady-state speedup assertion.
//!
//! Run with `cargo bench --manifest-path differential-tests/Cargo.toml --bench tokenize`.

use std::time::Instant;

use semalume::compiled::CompiledPlan;
use semalume::Lexicon;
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
    let root = manifest.parent().expect("repo root");
    let grammar = root.join("tests/fixtures/languages/json/json.parg.json");
    let classification = root.join("tests/fixtures/languages/json/json.smls.json");
    let request = load_request(&grammar, &classification, Some("json"), None, false)
        .expect("load json request");
    let plan_source = generate(&request).expect("generate json plan");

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

    let compiled_cold_start = Instant::now();
    let plan = CompiledPlan::from_json(&plan_source).expect("parse compiled plan");
    let compiled_first = plan
        .tokenize("json", None, &document)
        .expect("compiled tokenize");
    let compiled_cold = compiled_cold_start.elapsed();

    let interpreter_json = interpreter_first.canonical_json();
    let compiled_json_first = compiled_first.to_json();
    assert_eq!(
        interpreter_json, compiled_json_first,
        "compiled output must be byte-identical to the interpreter"
    );

    let iterations = 50u32;
    // Warm up both paths so the comparison is not distorted by the first
    // allocation/metrics touch.
    for _ in 0..3 {
        let _ = lexicon
            .tokenize("json", None, &document)
            .expect("interpreter warmup")
            .canonical_json();
        let _ = plan
            .tokenize("json", None, &document)
            .expect("compiled warmup")
            .to_json();
    }

    // Interleave short measurement rounds and keep the fastest average per
    // side: the minimum is robust to scheduler/CPU-frequency noise.
    let mut interpreter_steady = std::time::Duration::MAX;
    let mut compiled_steady = std::time::Duration::MAX;
    for _ in 0..5 {
        let interpreter_start = Instant::now();
        for _ in 0..iterations {
            let _ = lexicon
                .tokenize("json", None, &document)
                .expect("interpreter steady")
                .canonical_json();
        }
        let interpreter_round = interpreter_start.elapsed() / iterations;
        let compiled_start = Instant::now();
        for _ in 0..iterations {
            let _ = plan
                .tokenize("json", None, &document)
                .expect("compiled steady")
                .to_json();
        }
        let compiled_round = compiled_start.elapsed() / iterations;
        if interpreter_round < interpreter_steady {
            interpreter_steady = interpreter_round;
        }
        if compiled_round < compiled_steady {
            compiled_steady = compiled_round;
        }
    }

    let speedup = interpreter_steady.as_secs_f64() / compiled_steady.as_secs_f64();
    println!("interpreter cold start (load + first tokenize): {interpreter_cold:?}");
    println!("compiled plan cold start (parse + first tokenize): {compiled_cold:?}");
    println!("interpreter steady state: average {interpreter_steady:?} over {iterations} runs");
    println!("compiled plan steady state: average {compiled_steady:?} over {iterations} runs");
    println!("steady-state speedup: {speedup:.2}x");

    // Gate: byte-identical output above, and the compiled matcher must beat
    // the interpreter on the acceptance benchmark.
    assert!(
        compiled_steady < interpreter_steady,
        "compiled steady state {compiled_steady:?} is not faster than interpreter {interpreter_steady:?} ({speedup:.2}x)"
    );
}
