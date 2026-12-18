mod support;

use std::process::Output;

use serde_json::Value;
use support::{compile_generated, fixture_request, load_corpus, run_generated};

fn assert_corpus(language: &str, binary: &std::path::Path) {
    let corpus = load_corpus(language);
    let cases = corpus["cases"].as_array().expect("cases array");
    let mut accepted = 0usize;
    let mut unsupported = 0usize;
    for case in cases {
        let name = case["name"].as_str().expect("case name");
        let input = case["input"].as_str().expect("case input");
        let expect = &case["expect"];
        let output: Output = run_generated(binary, language, None, input);
        if expect["ok"].as_bool() == Some(true) {
            assert!(
                output.status.success(),
                "{language}/{name}: generated driver failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let actual: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
                panic!(
                    "{language}/{name}: invalid JSON output ({error}): {}",
                    String::from_utf8_lossy(&output.stdout)
                )
            });
            let expected = &expect["stream"];
            assert_eq!(
                &actual, expected,
                "{language}/{name}: token stream mismatch\ninput: {input:?}"
            );
            accepted += 1;
        } else {
            assert_eq!(
                output.status.code(),
                Some(2),
                "{language}/{name}: expected Unsupported failure, stderr: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            let construct = expect["construct"].as_str().expect("construct");
            assert!(
                stderr.contains("Unsupported")
                    && stderr.contains(&format!("construct: \"{construct}\"")),
                "{language}/{name}: expected construct {construct:?} in {stderr}"
            );
            unsupported += 1;
        }
    }
    assert!(accepted > 0, "{language}: corpus has no accepted cases");
    let _ = unsupported;
}

#[test]
fn plaintext_generated_matches_interpreter_golden() {
    let source = semalume_codegen::generate(&fixture_request("plaintext", true)).expect("generate");
    let binary = compile_generated("plaintext", &source);
    assert_corpus("plaintext", &binary);
}

#[test]
fn diff_generated_matches_interpreter_golden() {
    let source = semalume_codegen::generate(&fixture_request("diff", true)).expect("generate");
    let binary = compile_generated("diff", &source);
    assert_corpus("diff", &binary);
}

#[test]
fn json_generated_matches_interpreter_golden() {
    let source = semalume_codegen::generate(&fixture_request("json", true)).expect("generate");
    let binary = compile_generated("json", &source);
    assert_corpus("json", &binary);
}

#[test]
fn http_generated_dispatches_embedded_languages() {
    let request = fixture_request("http", true);
    let languages: Vec<&str> = request
        .languages
        .iter()
        .map(|source| source.language.as_str())
        .collect();
    assert_eq!(languages, vec!["http", "json", "plaintext"]);
    let source = semalume_codegen::generate(&request).expect("generate");
    let binary = compile_generated("http", &source);
    assert_corpus("http", &binary);

    // Embedded languages are also tokenizable directly in the closure.
    let output = run_generated(&binary, "plaintext", None, "embedded text");
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(value["language"], "plaintext");
    assert_eq!(value["tokens"][0]["role"], "text");
}

#[test]
fn missing_embedded_language_reports_explicit_diagnostic() {
    let request = fixture_request("http", false);
    assert_eq!(request.languages.len(), 1);
    let source = semalume_codegen::generate(&request).expect("generate");
    let binary = compile_generated("http_no_embedded", &source);
    let input = "POST /api HTTP/1.1\nContent-Type: application/json\n\n{\"a\": 1}";
    let output = run_generated(&binary, "http", None, input);
    assert!(
        output.status.success(),
        "missing embedded language must not fail the outer parse: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json");
    let body_start = input.find("{\"a\"").expect("body offset");
    let diagnostics = value["diagnostics"].as_array().expect("diagnostics");
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic["code"] == "embedded-language-missing"
                && diagnostic["severity"] == "warning"
                && diagnostic["message"] == "embedded language json is not loaded"
                && diagnostic["offset"].as_u64() == Some(body_start as u64)
        }),
        "unexpected diagnostics: {diagnostics:?}"
    );
    let token = value["tokens"]
        .as_array()
        .expect("tokens")
        .iter()
        .find(|token| token["offset"].as_u64() == Some(body_start as u64))
        .expect("body token");
    assert_eq!(token["role"], "text");
    assert!(token.get("language").is_none());
}

#[test]
fn embedded_depth_limit_is_diagnosed() {
    let grammar_json =
        std::fs::read_to_string(support::fixture_grammar("http")).expect("read http grammar");
    let classification_text = std::fs::read_to_string(support::fixture_classification("http"))
        .expect("read http classification");
    let mut classification: Value = serde_json::from_str(&classification_text).expect("json");
    let embedded = classification["embedded"]
        .as_array_mut()
        .expect("embedded array");
    for embed in embedded {
        embed["max_depth"] = Value::from(0);
    }
    let checksum = semalume_codegen::canonical::checksum(&classification, &["checksum"]);
    classification["checksum"] = Value::String(checksum);
    let request = semalume_codegen::CodegenRequest {
        main_language: "http".to_string(),
        languages: vec![semalume_codegen::LanguageSource {
            language: "http".to_string(),
            grammar_json,
            classification_json: serde_json::to_string(&classification).expect("serialize"),
        }],
    };
    let source = semalume_codegen::generate(&request).expect("generate");
    let binary = compile_generated("http_depth_limit", &source);
    let input = "POST /api HTTP/1.1\nContent-Type: application/json\n\n{\"a\": 1}";
    let output = run_generated(&binary, "http", None, input);
    assert!(
        output.status.success(),
        "depth limit must fall back to the outer token: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json");
    let diagnostics = value["diagnostics"].as_array().expect("diagnostics");
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic["code"] == "embedded-depth-limit"
                && diagnostic["message"]
                    == "embedded language json not entered: depth/cycle limit reached"
        }),
        "unexpected diagnostics: {diagnostics:?}"
    );
}

#[test]
fn path_bindings_win_over_rule_bindings_and_modifiers_are_normalized() {
    let classification_text = std::fs::read_to_string(support::fixture_classification("plaintext"))
        .expect("read classification");
    let mut classification: Value = serde_json::from_str(&classification_text).expect("json");
    classification["bindings"] = serde_json::json!([
        {
            "kind": "rule",
            "selector": "document_text",
            "role": "rule.role",
            "modifiers": ["z", "a", "a"]
        },
        {
            "kind": "path",
            "selector": "document_text",
            "role": "path.role",
            "modifiers": ["b", "b", "a"]
        }
    ]);
    let checksum = semalume_codegen::canonical::checksum(&classification, &["checksum"]);
    classification["checksum"] = Value::String(checksum);
    let grammar_json =
        std::fs::read_to_string(support::fixture_grammar("plaintext")).expect("read grammar");
    let request = semalume_codegen::CodegenRequest {
        main_language: "plaintext".to_string(),
        languages: vec![semalume_codegen::LanguageSource {
            language: "plaintext".to_string(),
            grammar_json,
            classification_json: serde_json::to_string(&classification).expect("serialize"),
        }],
    };
    let source = semalume_codegen::generate(&request).expect("generate");
    let binary = compile_generated("plaintext_path_binding", &source);
    let output = run_generated(&binary, "plaintext", None, "abc");
    assert!(
        output.status.success(),
        "path binding run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("json");
    let tokens = value["tokens"].as_array().expect("tokens");
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0]["role"], "path.role");
    assert_eq!(tokens[0]["modifiers"], serde_json::json!(["a", "b"]));
}
