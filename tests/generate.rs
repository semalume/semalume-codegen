mod support;

use serde_json::Value;

use semalume_codegen::canonical;
use semalume_codegen::{generate, load_request, CodegenError, CodegenRequest, LanguageSource};

fn read_fixture_pair(language: &str) -> (Value, Value) {
    let grammar =
        std::fs::read_to_string(support::fixture_grammar(language)).expect("read grammar");
    let classification = std::fs::read_to_string(support::fixture_classification(language))
        .expect("read classification");
    (
        serde_json::from_str(&grammar).expect("parse grammar"),
        serde_json::from_str(&classification).expect("parse classification"),
    )
}

fn finalize_parg(parg: &mut Value) -> String {
    let checksum = canonical::checksum(parg, &["checksum", "byte_checksum"]);
    parg["checksum"] = Value::String(checksum);
    serde_json::to_string(parg).expect("serialize grammar")
}

fn finalize_classification(classification: &mut Value) -> String {
    let checksum = canonical::checksum(classification, &["checksum"]);
    classification["checksum"] = Value::String(checksum);
    serde_json::to_string(classification).expect("serialize classification")
}

fn request_for(
    language: &str,
    grammar_json: String,
    classification_json: String,
) -> CodegenRequest {
    CodegenRequest {
        main_language: language.to_string(),
        languages: vec![LanguageSource {
            language: language.to_string(),
            grammar_json,
            classification_json,
        }],
    }
}

#[test]
fn generation_is_deterministic_and_order_independent() {
    let request = support::fixture_request("json", true);
    let first = generate(&request).expect("generate first");
    let second = generate(&request).expect("generate second");
    assert_eq!(first, second);
    let plan: Value = serde_json::from_str(&first).expect("plan is canonical JSON");
    assert_eq!(plan["kind"], "semalume.compiled-plan");
    assert_eq!(plan["schema_version"], "1.0.0");
    assert_eq!(plan["plan_format_version"], 1);
    assert_eq!(plan["main_language"], "json");
    assert_eq!(plan["main_entry"], "main");
    let expected_checksum = canonical::checksum(&plan, &["checksum"]);
    assert_eq!(plan["checksum"], expected_checksum);
    assert!(plan["languages"][0]["bindings"].is_array());
    assert!(plan["languages"][0]["entries"][0]["atoms"].is_array());
    assert!(plan["char_classes"].is_array());
    assert!(!plan["sources"].as_array().unwrap().is_empty());
    let manifest = env!("CARGO_MANIFEST_DIR");
    assert!(
        !first.contains(manifest),
        "generated plan must not contain local paths"
    );

    let mut http_request = support::fixture_request("http", true);
    let http_first = generate(&http_request).expect("generate http");
    http_request.languages.reverse();
    let http_reversed = generate(&http_request).expect("generate http reversed");
    assert_eq!(http_first, http_reversed);
    let http_plan: Value = serde_json::from_str(&http_first).expect("http plan");
    let languages: Vec<&str> = http_plan["languages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|language| language["id"].as_str().unwrap())
        .collect();
    assert_eq!(languages, vec!["http", "json", "plaintext"]);
}

#[test]
fn embedded_language_closure_is_resolved_from_sibling_directories() {
    let request = support::fixture_request("http", true);
    let mut languages: Vec<&str> = request
        .languages
        .iter()
        .map(|source| source.language.as_str())
        .collect();
    assert_eq!(languages.len(), 3);
    languages.sort_unstable();
    assert_eq!(languages, vec!["http", "json", "plaintext"]);

    let only_main = support::fixture_request("http", false);
    assert_eq!(only_main.languages.len(), 1);
    assert_eq!(only_main.languages[0].language, "http");
}

#[test]
fn unsupported_atom_is_reported_not_compiled() {
    let (mut parg, mut classification) = read_fixture_pair("plaintext");
    parg["entries"]["main"]["grammar"]["atoms"]
        .as_array_mut()
        .expect("atoms")
        .push(serde_json::json!({
            "Constant": {
                "value": "x"
            }
        }));
    let grammar_json = finalize_parg(&mut parg);
    classification["grammar"]["checksum"] = parg["checksum"].clone();
    let classification_json = finalize_classification(&mut classification);
    let error = generate(&request_for("plaintext", grammar_json, classification_json))
        .expect_err("Constant is outside the subset");
    match error {
        CodegenError::Unsupported { construct, detail } => {
            assert_eq!(construct, "Constant");
            assert!(detail.contains("language plaintext"));
            assert!(detail.contains("atom 3"));
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn lookbehind_fixture_is_supported() {
    let request = support::fixture_request("unixconfig", false);
    let plan = generate(&request).expect("Lookbehind is supported");
    assert!(plan.contains("\"LookbehindRegex\""));
    assert!(plan.contains("\"positive\":false"));
}

#[test]
fn unsupported_regex_pattern_is_reported() {
    let (mut parg, mut classification) = read_fixture_pair("plaintext");
    let atoms = parg["entries"]["main"]["grammar"]["atoms"]
        .as_array_mut()
        .expect("atoms");
    let mut replaced = false;
    for atom in atoms {
        if let Some(re_pattern) = atom.get_mut("Re").and_then(|re| re.get_mut("pattern")) {
            *re_pattern = Value::String("[a-z]+".to_string());
            replaced = true;
        }
    }
    assert!(replaced, "fixture grammar has a Re atom");
    let grammar_json = finalize_parg(&mut parg);
    classification["grammar"]["checksum"] = parg["checksum"].clone();
    let classification_json = finalize_classification(&mut classification);
    let error = generate(&request_for("plaintext", grammar_json, classification_json))
        .expect_err("general regex must be rejected");
    match error {
        CodegenError::Unsupported { construct, detail } => {
            assert_eq!(construct, "Re");
            assert!(detail.contains("[a-z]+") || detail.contains("outside the generated subset"));
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn preprocess_tables_and_entry_bindings_are_accepted() {
    let (mut parg, mut classification) = read_fixture_pair("plaintext");
    parg["preprocess"] = serde_json::json!({
        "normalize": [{"op": "const_map", "from": "a", "to": "b"}]
    });
    parg["tables"] = serde_json::json!({
        "keywords": {"rows": [{"name": "if", "role": "keyword"}]}
    });
    parg["entries"]["main"]["bindings"] = serde_json::json!([
        {"capture": "document_text", "path": "", "type": "string"}
    ]);
    let grammar_json = finalize_parg(&mut parg);
    classification["grammar"]["checksum"] = parg["checksum"].clone();
    let classification_json = finalize_classification(&mut classification);
    let plan = generate(&request_for("plaintext", grammar_json, classification_json))
        .expect("preprocess/tables/bindings are tolerated by the tokenizer");
    let value: Value = serde_json::from_str(&plan).expect("plan JSON");
    assert_eq!(value["kind"], "semalume.compiled-plan");
    assert_eq!(value["main_language"], "plaintext");
}

#[test]
fn unsupported_resync_is_reported() {
    let (mut parg, mut classification) = read_fixture_pair("plaintext");
    parg["entries"]["main"]["resync"] = serde_json::json!({"grammar": {"atoms": [], "root": 0}});
    let grammar_json = finalize_parg(&mut parg);
    classification["grammar"]["checksum"] = parg["checksum"].clone();
    let classification_json = finalize_classification(&mut classification);
    let error = generate(&request_for("plaintext", grammar_json, classification_json))
        .expect_err("recovery resync must be rejected");
    match error {
        CodegenError::Unsupported { construct, detail } => {
            assert_eq!(construct, "resync");
            assert!(detail.contains("resync"));
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn unsupported_binding_kind_is_reported() {
    let (mut parg, mut classification) = read_fixture_pair("plaintext");
    classification["bindings"][0]["kind"] = Value::String("dynamic".to_string());
    let grammar_json = finalize_parg(&mut parg);
    let classification_json = finalize_classification(&mut classification);
    let error = generate(&request_for("plaintext", grammar_json, classification_json))
        .expect_err("dynamic binding must be rejected");
    match error {
        CodegenError::Unsupported { construct, detail } => {
            assert_eq!(construct, "binding");
            assert!(detail.contains("dynamic"));
        }
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn checksum_mismatch_is_reported() {
    let (mut parg, mut classification) = read_fixture_pair("plaintext");
    classification["defaults"]["role"] = Value::String("tampered".to_string());
    let grammar_json = finalize_parg(&mut parg);
    let classification_json = serde_json::to_string(&classification).expect("serialize");
    let error = generate(&request_for("plaintext", grammar_json, classification_json))
        .expect_err("checksum mismatch must fail");
    match error {
        CodegenError::InvalidArtifact { detail } => {
            assert!(detail.contains("checksum mismatch"), "{detail}");
        }
        other => panic!("expected InvalidArtifact, got {other:?}"),
    }
}

#[test]
fn grammar_pairing_mismatch_is_reported() {
    let (mut parg, mut classification) = read_fixture_pair("plaintext");
    let grammar_json = finalize_parg(&mut parg);
    classification["grammar"]["checksum"] = Value::String("sha256:0000".to_string());
    let classification_json = finalize_classification(&mut classification);
    let error = generate(&request_for("plaintext", grammar_json, classification_json))
        .expect_err("pairing mismatch must fail");
    match error {
        CodegenError::InvalidArtifact { detail } => {
            assert!(detail.contains("grammar pairing error"), "{detail}");
        }
        other => panic!("expected InvalidArtifact, got {other:?}"),
    }
}

#[test]
fn load_request_rejects_language_mismatch() {
    let error = load_request(
        &support::fixture_grammar("json"),
        &support::fixture_classification("json"),
        Some("plaintext"),
        None,
        false,
    )
    .expect_err("language mismatch must fail");
    assert!(matches!(error, CodegenError::InvalidArtifact { .. }));
}

#[test]
fn checked_in_json_plan_sample_is_up_to_date() {
    let request = support::fixture_request("json", true);
    let plan = generate(&request).expect("generate json");
    let checked_in = include_str!("fixtures/generated/json.plan.json");
    assert_eq!(
        plan, checked_in,
        "regenerate tests/fixtures/generated/json.plan.json with:\n  cargo run -- generate \
         --grammar tests/fixtures/languages/json/json.parg.json \
         --classification tests/fixtures/languages/json/json.smls.json \
         --output tests/fixtures/generated/json.plan.json"
    );
}
