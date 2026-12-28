//! Live differential tests: canonical compiled plans executed by the
//! `semalume` shared runtime vs the `semalume` interpreter on the checked-in
//! acceptance corpus and synthetic binding/embedded cases.

use std::path::PathBuf;

use semalume::compiled::CompiledPlan;
use semalume::Lexicon;
use semalume_codegen::{
    canonical, generate, load_request, CodegenError, CodegenRequest, LanguageSource,
};
use serde_json::Value;

fn codegen_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("parent directory")
        .to_path_buf()
}

fn fixture_grammar(language: &str) -> PathBuf {
    codegen_root()
        .join("tests")
        .join("fixtures")
        .join("languages")
        .join(language)
        .join(format!("{language}.parg.json"))
}

fn fixture_classification(language: &str) -> PathBuf {
    codegen_root()
        .join("tests")
        .join("fixtures")
        .join("languages")
        .join(language)
        .join(format!("{language}.smls.json"))
}

fn fixture_request(language: &str, include_embedded: bool) -> CodegenRequest {
    load_request(
        &fixture_grammar(language),
        &fixture_classification(language),
        Some(language),
        None,
        include_embedded,
    )
    .expect("load fixture request")
}

fn fixture_lexicon(language: &str, include_embedded: bool) -> Lexicon {
    let mut lexicon = Lexicon::new();
    if include_embedded {
        lexicon
            .load_language_with_embedded(
                language,
                &fixture_grammar(language),
                &fixture_classification(language),
            )
            .expect("load fixture language");
    } else {
        lexicon
            .load_language(
                language,
                &fixture_grammar(language),
                &fixture_classification(language),
            )
            .expect("load fixture language");
    }
    lexicon
}

fn compile_plan(request: &CodegenRequest) -> CompiledPlan {
    let source = generate(request).expect("generate plan");
    CompiledPlan::from_json(&source).expect("parse compiled plan")
}

fn load_corpus(language: &str) -> Value {
    let path = codegen_root()
        .join("tests")
        .join("fixtures")
        .join("corpus")
        .join(format!("{language}.json"));
    let text = std::fs::read_to_string(path).expect("read corpus");
    serde_json::from_str(&text).expect("parse corpus")
}

fn finalize_classification(mut classification: Value) -> String {
    let checksum = semalume_codegen::canonical::checksum(&classification, &["checksum"]);
    classification["checksum"] = Value::String(checksum);
    serde_json::to_string(&classification).expect("serialize classification")
}

fn assert_same_spans_and_diagnostics(compiled: &str, interpreter: &str, expected_code: &str) {
    let compiled_value: Value = serde_json::from_str(compiled).expect("compiled stream JSON");
    let interpreter_value: Value =
        serde_json::from_str(interpreter).expect("interpreter stream JSON");
    assert!(
        compiled.contains(expected_code),
        "compiled stream missing {expected_code}: {compiled}"
    );
    assert!(
        interpreter.contains(expected_code),
        "interpreter stream missing {expected_code}: {interpreter}"
    );
    let compiled_codes: Vec<&str> = compiled_value["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter_map(|diagnostic| diagnostic["code"].as_str())
        .collect();
    let interpreter_codes: Vec<&str> = interpreter_value["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter_map(|diagnostic| diagnostic["code"].as_str())
        .collect();
    assert_eq!(compiled_codes, interpreter_codes);
    let compiled_tokens = compiled_value["tokens"].as_array().expect("tokens");
    let interpreter_tokens = interpreter_value["tokens"].as_array().expect("tokens");
    assert_eq!(compiled_tokens.len(), interpreter_tokens.len());
    for (compiled_token, interpreter_token) in compiled_tokens.iter().zip(interpreter_tokens) {
        for field in ["offset", "length", "line", "column", "language"] {
            assert_eq!(
                compiled_token[field], interpreter_token[field],
                "token field {field} differs: {compiled_token} vs {interpreter_token}"
            );
        }
    }
}

#[test]
fn byte_identical_streams_on_corpus_for_all_fixture_languages() {
    for language in ["plaintext", "diff", "json", "http"] {
        let request = fixture_request(language, true);
        let plan = compile_plan(&request);
        let lexicon = fixture_lexicon(language, true);
        let corpus = load_corpus(language);
        let mut accepted = 0usize;
        let mut unsupported = 0usize;
        for case in corpus["cases"].as_array().expect("cases") {
            let name = case["name"].as_str().expect("name");
            let input = case["input"].as_str().expect("input");
            let expect = &case["expect"];
            if expect["ok"].as_bool() == Some(true) {
                let stream = plan
                    .tokenize(language, None, input)
                    .unwrap_or_else(|error| {
                        panic!("{language}/{name}: compiled plan failed: {error}")
                    });
                let expected = canonical::canonical_json(&expect["stream"]);
                assert_eq!(
                    expected,
                    stream.to_json(),
                    "{language}/{name}: byte mismatch on input {input:?}"
                );
                accepted += 1;
            } else {
                let error = plan
                    .tokenize(language, None, input)
                    .expect_err("expected explicit Unsupported fallback");
                let text = error.to_string();
                assert!(
                    text.contains("unsupported construct") && text.contains("parse-recovery"),
                    "{language}/{name}: unexpected error {text}"
                );
                // Malformed inputs fall back to the interpreter; prove the
                // interpreter still has an answer for every fallback case.
                let interpreter_result = lexicon.tokenize(language, None, input);
                assert!(
                    interpreter_result.is_ok(),
                    "{language}/{name}: interpreter failed unexpectedly"
                );
                unsupported += 1;
            }
        }
        assert!(accepted > 0, "{language}: no accepted corpus cases");
        if matches!(language, "json" | "http") {
            assert!(unsupported > 0, "{language}: no fallback corpus cases");
        }
    }
}

#[test]
fn path_binding_precedence_and_modifier_normalization_match_interpreter() {
    let grammar_json = std::fs::read_to_string(fixture_grammar("plaintext")).expect("read grammar");
    let classification_text =
        std::fs::read_to_string(fixture_classification("plaintext")).expect("read classification");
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
    let classification_json = finalize_classification(classification);
    let mut lexicon = Lexicon::new();
    lexicon
        .load_language_from_json("plaintext", &grammar_json, &classification_json)
        .expect("load synthetic language");
    let request = CodegenRequest {
        main_language: "plaintext".to_string(),
        languages: vec![LanguageSource {
            language: "plaintext".to_string(),
            grammar_json,
            classification_json,
        }],
    };
    let plan = compile_plan(&request);
    for input in ["", "abc", "hello\nworld"] {
        let compiled = plan
            .tokenize("plaintext", None, input)
            .expect("compiled tokenize")
            .to_json();
        let interpreter = lexicon
            .tokenize("plaintext", None, input)
            .expect("interpreter")
            .canonical_json();
        assert_eq!(compiled, interpreter, "input {input:?}");
    }
}

#[test]
fn missing_embedded_language_fallback_matches_interpreter() {
    let request = fixture_request("http", false);
    let plan = compile_plan(&request);
    let lexicon = fixture_lexicon("http", false);
    let input = "POST /api HTTP/1.1\nContent-Type: application/json\n\n{\"a\": 1}";
    let compiled = plan
        .tokenize("http", None, input)
        .expect("compiled tokenize")
        .to_json();
    let interpreter = lexicon
        .tokenize("http", None, input)
        .expect("interpreter")
        .canonical_json();
    assert_same_spans_and_diagnostics(&compiled, &interpreter, "embedded-language-missing");
}

#[test]
fn embedded_depth_limit_matches_interpreter() {
    let grammar_json = std::fs::read_to_string(fixture_grammar("http")).expect("read grammar");
    let classification_text =
        std::fs::read_to_string(fixture_classification("http")).expect("read classification");
    let mut classification: Value = serde_json::from_str(&classification_text).expect("json");
    for embed in classification["embedded"].as_array_mut().expect("embedded") {
        embed["max_depth"] = Value::from(0);
    }
    let classification_json = finalize_classification(classification);
    let mut lexicon = Lexicon::new();
    lexicon
        .load_language_from_json("http", &grammar_json, &classification_json)
        .expect("load synthetic language");
    let request = CodegenRequest {
        main_language: "http".to_string(),
        languages: vec![LanguageSource {
            language: "http".to_string(),
            grammar_json,
            classification_json,
        }],
    };
    let plan = compile_plan(&request);
    let input = "POST /api HTTP/1.1\nContent-Type: application/json\n\n{\"a\": 1}";
    let compiled = plan
        .tokenize("http", None, input)
        .expect("compiled tokenize")
        .to_json();
    let interpreter = lexicon
        .tokenize("http", None, input)
        .expect("interpreter")
        .canonical_json();
    assert_same_spans_and_diagnostics(&compiled, &interpreter, "embedded-depth-limit");
}

#[test]
fn generated_code_has_explicit_unsupported_error_contract() {
    // A grammar outside the subset fails generation with `Unsupported`
    // rather than emitting an approximate plan.
    let grammar_text =
        std::fs::read_to_string(fixture_grammar("plaintext")).expect("read plaintext grammar");
    let mut parg: Value = serde_json::from_str(&grammar_text).expect("parse grammar");
    parg["entries"]["main"]["grammar"]["atoms"]
        .as_array_mut()
        .expect("atoms")
        .push(serde_json::json!({
            "Constant": {
                "value": "x"
            }
        }));
    let checksum = semalume_codegen::canonical::checksum(&parg, &["checksum", "byte_checksum"]);
    parg["checksum"] = Value::String(checksum);
    let grammar_json = serde_json::to_string(&parg).expect("serialize parg");
    let classification_text = std::fs::read_to_string(fixture_classification("plaintext"))
        .expect("read plaintext classification");
    let mut classification: Value = serde_json::from_str(&classification_text).expect("json");
    classification["grammar"]["checksum"] = parg["checksum"].clone();
    let classification_json = finalize_classification(classification);
    let request = CodegenRequest {
        main_language: "plaintext".to_string(),
        languages: vec![LanguageSource {
            language: "plaintext".to_string(),
            grammar_json,
            classification_json,
        }],
    };
    let error = generate(&request).expect_err("Constant unsupported");
    assert!(matches!(
        error,
        CodegenError::Unsupported { ref construct, .. } if construct == "Constant"
    ));
}

#[test]
fn lookbehind_fixture_matches_interpreter() {
    let request = fixture_request("unixconfig", false);
    let plan = compile_plan(&request);
    let lexicon = fixture_lexicon("unixconfig", false);
    for input in [
        "# comment\nkey = value\n",
        "key: 1\n",
        "[section]\nvalue = 42\n",
        "\n\n",
    ] {
        let interpreter = lexicon
            .tokenize("unixconfig", None, input)
            .expect("interpreter tokenize");
        match plan.tokenize("unixconfig", None, input) {
            Ok(stream) => {
                assert_eq!(
                    interpreter.canonical_json(),
                    stream.to_json(),
                    "unixconfig mismatch on input {input:?}"
                );
            }
            Err(error) => {
                let text = error.to_string();
                assert!(text.contains("parse-recovery"), "{text}");
                assert!(
                    interpreter
                        .diagnostics
                        .iter()
                        .any(|diagnostic| diagnostic.code == "parse-recovery"),
                    "unexpected fallback on input {input:?}"
                );
            }
        }
    }
}
