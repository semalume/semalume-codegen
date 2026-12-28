mod support;

use serde_json::Value;

use semalume_codegen::{canonical, generate};

fn parse_plan(source: &str) -> Value {
    serde_json::from_str(source).expect("plan must be valid JSON")
}

fn assert_canonical_plan(plan: &Value, main_language: &str) {
    assert_eq!(plan["kind"], "semalume.compiled-plan");
    assert_eq!(plan["schema_version"], "1.0.0");
    assert_eq!(plan["plan_format_version"], 1);
    assert_eq!(plan["main_language"], main_language);
    assert_eq!(plan["checksum"], canonical::checksum(plan, &["checksum"]));
    let languages = plan["languages"].as_array().expect("languages");
    assert!(!languages.is_empty());
    let ids: Vec<&str> = languages
        .iter()
        .map(|language| language["id"].as_str().expect("language id"))
        .collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "plan languages must be sorted");
    for language in languages {
        let entries = language["entries"].as_array().expect("entries");
        assert!(!entries.is_empty());
        for entry in entries {
            let atoms = entry["atoms"].as_array().expect("atoms");
            assert!(entry["root"].as_u64().unwrap() < atoms.len() as u64);
            if let Some(memo) = entry["memo_modes"].as_array() {
                assert!(memo.is_empty() || memo.len() == atoms.len());
            }
        }
        assert!(language["defaults"]["role"].is_string());
        assert!(language["bindings"].is_array());
        assert!(language["embeds"].is_array());
    }
    assert!(plan["char_classes"].is_array());
    let sources = plan["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), languages.len());
    for source in sources {
        assert!(source["grammar_checksum"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert!(source["semantics_checksum"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert!(source["source_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
    }
}

#[test]
fn fixture_plans_are_canonical_and_include_provenance() {
    for language in ["plaintext", "diff", "json", "http"] {
        let request = support::fixture_request(language, true);
        let plan = parse_plan(&generate(&request).expect("generate fixture plan"));
        assert_canonical_plan(&plan, language);
    }
}

#[test]
fn http_plan_links_embedded_languages_and_direct_tokenization_entries() {
    let request = support::fixture_request("http", true);
    let plan = parse_plan(&generate(&request).expect("generate http plan"));
    let ids: Vec<&str> = plan["languages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|language| language["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["http", "json", "plaintext"]);
    let plaintext = &plan["languages"][2];
    assert_eq!(plaintext["id"], "plaintext");
    assert!(!plaintext["entries"].as_array().unwrap().is_empty());
}

#[test]
fn missing_embedded_language_keeps_declaration_without_linking_artifacts() {
    let request = support::fixture_request("http", false);
    assert_eq!(request.languages.len(), 1);
    let plan = parse_plan(&generate(&request).expect("generate unlinked http plan"));
    assert_canonical_plan(&plan, "http");
    let ids: Vec<&str> = plan["languages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|language| language["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["http"]);
    let embeds = plan["languages"][0]["embeds"].as_array().unwrap();
    assert!(embeds.iter().any(|embed| embed["language"] == "json"));
    assert!(embeds.iter().any(|embed| embed["language"] == "plaintext"));
}

#[test]
fn embedded_depth_limit_and_binding_order_are_preserved_in_plan() {
    let grammar_json =
        std::fs::read_to_string(support::fixture_grammar("http")).expect("read http grammar");
    let classification_text = std::fs::read_to_string(support::fixture_classification("http"))
        .expect("read http classification");
    let mut classification: Value = serde_json::from_str(&classification_text).expect("json");
    for embed in classification["embedded"].as_array_mut().unwrap() {
        embed["max_depth"] = Value::from(0);
    }
    classification["checksum"] = Value::String(canonical::checksum(&classification, &["checksum"]));
    let request = semalume_codegen::CodegenRequest {
        main_language: "http".to_string(),
        languages: vec![semalume_codegen::LanguageSource {
            language: "http".to_string(),
            grammar_json,
            classification_json: serde_json::to_string(&classification).expect("serialize"),
        }],
    };
    let plan = parse_plan(&generate(&request).expect("generate depth-limited plan"));
    for embed in plan["languages"][0]["embeds"].as_array().unwrap() {
        assert_eq!(embed["max_depth"], 0);
    }

    let classification_text = std::fs::read_to_string(support::fixture_classification("plaintext"))
        .expect("read plaintext classification");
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
    classification["checksum"] = Value::String(canonical::checksum(&classification, &["checksum"]));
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
    let plan = parse_plan(&generate(&request).expect("generate binding plan"));
    let bindings = plan["languages"][0]["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 2);
    assert_eq!(bindings[0]["kind"], "rule");
    assert_eq!(bindings[0]["modifiers"], serde_json::json!(["a", "z"]));
    assert_eq!(bindings[1]["kind"], "path");
    assert_eq!(bindings[1]["modifiers"], serde_json::json!(["a", "b"]));
}

#[test]
fn lazy_repetition_and_trivia_atoms_compile_to_plan_data() {
    let grammar_json =
        std::fs::read_to_string(support::fixture_grammar("plaintext")).expect("read grammar");
    let mut parg: Value = serde_json::from_str(&grammar_json).expect("json");
    let atoms = parg["entries"]["main"]["grammar"]["atoms"]
        .as_array_mut()
        .expect("atoms");
    atoms.push(serde_json::json!({
        "LazyRepetition": {"atom": 0, "min": 0, "max": null, "tag": "Repetition"}
    }));
    atoms.push(serde_json::json!({
        "Trivia": {"atom": 0}
    }));
    let parg_json = canonical::checksum(&parg, &["checksum", "byte_checksum"]);
    parg["checksum"] = Value::String(parg_json);
    let grammar_json = serde_json::to_string(&parg).expect("serialize");
    let classification_text = std::fs::read_to_string(support::fixture_classification("plaintext"))
        .expect("read classification");
    let mut classification: Value = serde_json::from_str(&classification_text).expect("json");
    classification["grammar"]["checksum"] = parg["checksum"].clone();
    classification["checksum"] = Value::String(canonical::checksum(&classification, &["checksum"]));
    let request = semalume_codegen::CodegenRequest {
        main_language: "plaintext".to_string(),
        languages: vec![semalume_codegen::LanguageSource {
            language: "plaintext".to_string(),
            grammar_json,
            classification_json: serde_json::to_string(&classification).expect("serialize"),
        }],
    };
    let plan_source = generate(&request).expect("generate lazy/trivia plan");
    let plan = parse_plan(&plan_source);
    assert_canonical_plan(&plan, "plaintext");
    assert!(plan_source.contains("\"LazyRepetition\""));
    assert!(plan_source.contains("\"Trivia\""));
}
