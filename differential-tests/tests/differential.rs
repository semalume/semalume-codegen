//! Live differential tests: generated Rust source vs the `semalume` interpreter
//! on the checked-in acceptance corpus and synthetic binding/embedded cases.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use semalume::Lexicon;
use semalume_codegen::{generate, load_request, CodegenRequest, LanguageSource};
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

fn compile_generated(tag: &str, source: &str) -> PathBuf {
    let root = std::env::var("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("semalume-codegen-differential"))
        .join(tag);
    std::fs::create_dir_all(&root).expect("create temp build dir");
    let generated = root.join("generated.rs");
    let driver = root.join("driver.rs");
    let binary = root.join("driver");
    std::fs::write(&generated, source).expect("write generated source");
    std::fs::write(
        &driver,
        "\
#[path = \"generated.rs\"]
mod generated;

use std::io::Read;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let language = args.get(1).map(String::as_str).unwrap_or(\"\");
    let entry = args.get(2).filter(|value| !value.is_empty()).map(String::as_str);
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).expect(\"read stdin\");
    match generated::tokenize_language(language, entry, &input) {
        Ok(stream) => println!(\"{}\", stream.to_json()),
        Err(error) => {
            eprintln!(\"UNSUPPORTED:{error:?}\");
            std::process::exit(2);
        }
    }
}
",
    )
    .expect("write driver");
    let rustc = std::env::var("RUSTC")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            if let Ok(cargo) = std::env::var("CARGO") {
                let candidate = Path::new(&cargo).with_file_name("rustc");
                if candidate.exists() {
                    return candidate.to_string_lossy().into_owned();
                }
            }
            "rustc".to_string()
        });
    let output = Command::new(rustc)
        .arg("--edition=2021")
        .arg(&driver)
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("invoke rustc");
    assert!(
        output.status.success(),
        "rustc failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    binary
}

fn run_generated(binary: &Path, language: &str, input: &str) -> std::process::Output {
    let mut child = Command::new(binary)
        .arg(language)
        .arg("")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn generated driver");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write input");
    child.wait_with_output().expect("wait generated driver")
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

#[test]
fn byte_identical_streams_on_corpus_for_all_fixture_languages() {
    for language in ["plaintext", "diff", "json", "http"] {
        let request = fixture_request(language, true);
        let source = generate(&request).expect("generate");
        let binary = compile_generated(language, &source);
        let lexicon = fixture_lexicon(language, true);
        let corpus = load_corpus(language);
        let mut accepted = 0usize;
        let mut unsupported = 0usize;
        for case in corpus["cases"].as_array().expect("cases") {
            let name = case["name"].as_str().expect("name");
            let input = case["input"].as_str().expect("input");
            let expect = &case["expect"];
            let generated = run_generated(&binary, language, input);
            if expect["ok"].as_bool() == Some(true) {
                assert!(
                    generated.status.success(),
                    "{language}/{name}: generated driver failed: {}",
                    String::from_utf8_lossy(&generated.stderr)
                );
                let generated_json = String::from_utf8(generated.stdout)
                    .expect("utf8")
                    .trim_end()
                    .to_string();
                let interpreter = lexicon
                    .tokenize(language, None, input)
                    .expect("interpreter tokenize")
                    .canonical_json();
                assert_eq!(
                    interpreter, generated_json,
                    "{language}/{name}: byte mismatch on input {input:?}"
                );
                accepted += 1;
            } else {
                assert_eq!(
                    generated.status.code(),
                    Some(2),
                    "{language}/{name}: expected explicit Unsupported fallback"
                );
                let stderr = String::from_utf8_lossy(&generated.stderr);
                assert!(
                    stderr.contains("Unsupported")
                        && stderr.contains("construct: \"parse-recovery\""),
                    "{language}/{name}: unexpected stderr {stderr}"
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
    let source = generate(&request).expect("generate");
    let binary = compile_generated("path_binding", &source);
    for input in ["", "abc", "hello\nworld"] {
        let generated = run_generated(&binary, "plaintext", input);
        assert!(generated.status.success());
        let generated_json = String::from_utf8(generated.stdout)
            .expect("utf8")
            .trim_end()
            .to_string();
        let interpreter = lexicon
            .tokenize("plaintext", None, input)
            .expect("interpreter")
            .canonical_json();
        assert_eq!(generated_json, interpreter, "input {input:?}");
    }
}

#[test]
fn missing_embedded_language_fallback_matches_interpreter() {
    let request = fixture_request("http", false);
    let source = generate(&request).expect("generate");
    let binary = compile_generated("missing_embedded", &source);
    let lexicon = fixture_lexicon("http", false);
    let input = "POST /api HTTP/1.1\nContent-Type: application/json\n\n{\"a\": 1}";
    let generated = run_generated(&binary, "http", input);
    assert!(generated.status.success());
    let generated_json = String::from_utf8(generated.stdout)
        .expect("utf8")
        .trim_end()
        .to_string();
    let interpreter = lexicon
        .tokenize("http", None, input)
        .expect("interpreter")
        .canonical_json();
    assert_eq!(generated_json, interpreter);
    assert!(generated_json.contains("embedded-language-missing"));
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
    let source = generate(&request).expect("generate");
    let binary = compile_generated("depth_limit", &source);
    let input = "POST /api HTTP/1.1\nContent-Type: application/json\n\n{\"a\": 1}";
    let generated = run_generated(&binary, "http", input);
    assert!(generated.status.success());
    let generated_json = String::from_utf8(generated.stdout)
        .expect("utf8")
        .trim_end()
        .to_string();
    let interpreter = lexicon
        .tokenize("http", None, input)
        .expect("interpreter")
        .canonical_json();
    assert_eq!(generated_json, interpreter);
    assert!(generated_json.contains("embedded-depth-limit"));
}

#[test]
fn generated_code_has_explicit_unsupported_error_contract() {
    // A grammar outside the subset fails generation with `Unsupported`
    // rather than emitting approximate matcher code.
    let grammar_text =
        std::fs::read_to_string(fixture_grammar("plaintext")).expect("read plaintext grammar");
    let mut parg: Value = serde_json::from_str(&grammar_text).expect("parse grammar");
    parg["entries"]["main"]["grammar"]["atoms"]
        .as_array_mut()
        .expect("atoms")
        .push(serde_json::json!({
            "LazyRepetition": {
                "atom": 0,
                "min": 0,
                "max": null,
                "tag": "Repetition"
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
    let error = generate(&request).expect_err("LazyRepetition unsupported");
    let text = error.to_string();
    assert!(text.contains("Unsupported"));
    assert!(text.contains("LazyRepetition"));
}

#[test]
fn lookbehind_fixture_matches_interpreter() {
    let request = fixture_request("unixconfig", false);
    let source = generate(&request).expect("generate unixconfig");
    let binary = compile_generated("unixconfig", &source);
    let lexicon = fixture_lexicon("unixconfig", false);
    for input in [
        "# comment\nkey = value\n",
        "key: 1\n",
        "[section]\nvalue = 42\n",
        "\n\n",
    ] {
        let generated = run_generated(&binary, "unixconfig", input);
        let interpreter = lexicon
            .tokenize("unixconfig", None, input)
            .expect("interpreter tokenize");
        if generated.status.success() {
            let generated_json = String::from_utf8(generated.stdout)
                .expect("utf8")
                .trim_end()
                .to_string();
            assert_eq!(
                interpreter.canonical_json(),
                generated_json,
                "unixconfig mismatch on input {input:?}"
            );
        } else {
            assert_eq!(generated.status.code(), Some(2));
            let stderr = String::from_utf8_lossy(&generated.stderr);
            assert!(stderr.contains("parse-recovery"), "{stderr}");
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
