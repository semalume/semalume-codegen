//! Broad differential tests: generated Rust matchers vs the `semalume`
//! interpreter across the sealed language artifacts in the workspace's
//! `build/artifacts/languages` corpus (skipped when the artifacts are absent,
//! so CI without the sibling artifacts stays green), plus synthetic grammars
//! covering the state/lookbehind/capture/Unicode constructs.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use semalume::Lexicon;
use semalume_codegen::canonical;
use semalume_codegen::{generate, load_request, CodegenRequest, LanguageSource};
use serde_json::{json, Value};

const SAMPLE_LANGUAGES: &[&str] = &[
    "output",
    "plaintext",
    "unixconfig",
    "diff",
    "roboconf_graph",
    "json",
    "http",
    "gap",
    "tex",
    "smali",
    "isbl",
    "lua",
    "awk",
    "devicetree",
    "bsl",
];

const SAMPLE_INPUTS: &[&str] = &[
    "",
    "a",
    "abc\n",
    "x = 1;\n",
    "  ",
    "foo bar baz",
    "// comment\n",
    "# comment\n",
    "123 456\n",
    "if a then b end\n",
    "<?php echo 1; ?>\n",
    "<!-- x -->\n",
    "-- comment\n",
    "{ \"a\": 1 }\n",
    "fn main() {}\n",
    "import x\n",
    "a,b,c",
    "value: 42",
    "begin\n  x\nend\n",
    "SELECT * FROM t;\n",
];

fn codegen_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("parent directory")
        .to_path_buf()
}

fn artifacts_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SEMALUME_ARTIFACTS_DIR") {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            return Some(path);
        }
    }
    let candidate = codegen_root()
        .parent()?
        .join("build")
        .join("artifacts")
        .join("languages");
    candidate.is_dir().then_some(candidate)
}

fn discover_languages(dir: &Path) -> Vec<String> {
    let mut languages = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return languages;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if path.join(format!("{name}.parg.json")).exists()
            && path.join(format!("{name}.smls.json")).exists()
        {
            languages.push(name);
        }
    }
    languages.sort();
    languages
}

fn selected_languages(available: &[String]) -> Vec<String> {
    if let Ok(raw) = std::env::var("SEMALUME_DIFFERENTIAL_LANGUAGES") {
        let wanted: Vec<String> = raw
            .split(',')
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .filter(|value| available.iter().any(|candidate| candidate == value))
            .collect();
        if !wanted.is_empty() {
            return wanted;
        }
    }
    if std::env::var("SEMALUME_DIFFERENTIAL_ALL").ok().as_deref() == Some("1") {
        return available.to_vec();
    }
    let mut sample: Vec<String> = SAMPLE_LANGUAGES
        .iter()
        .filter(|name| available.iter().any(|candidate| candidate == *name))
        .map(|name| (*name).to_string())
        .collect();
    if sample.is_empty() {
        sample = available.iter().take(8).cloned().collect();
    }
    sample
}

fn grammar_path(dir: &Path, language: &str) -> PathBuf {
    dir.join(language).join(format!("{language}.parg.json"))
}

fn classification_path(dir: &Path, language: &str) -> PathBuf {
    dir.join(language).join(format!("{language}.smls.json"))
}

fn atom_count(dir: &Path, language: &str) -> usize {
    let text = match std::fs::read_to_string(grammar_path(dir, language)) {
        Ok(text) => text,
        Err(_) => return 0,
    };
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    value
        .get("entries")
        .and_then(Value::as_object)
        .map(|entries| {
            entries
                .values()
                .filter_map(|entry| {
                    entry
                        .get("grammar")
                        .and_then(|grammar| grammar.get("atoms"))
                        .and_then(Value::as_array)
                        .map(Vec::len)
                })
                .sum()
        })
        .unwrap_or(0)
}

fn rustc_path() -> String {
    if let Ok(rustc) = std::env::var("RUSTC") {
        if !rustc.is_empty() {
            return rustc;
        }
    }
    if let Ok(cargo) = std::env::var("CARGO") {
        let candidate = Path::new(&cargo).with_file_name("rustc");
        if candidate.exists() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "rustc".to_string()
}

fn compile_generated(tag: &str, source: &str) -> PathBuf {
    let root = std::env::var("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("semalume-codegen-corpus"))
        .join(tag);
    std::fs::create_dir_all(&root).expect("create build dir");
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
    let output = Command::new(rustc_path())
        .arg("--edition=2021")
        .arg(&driver)
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("invoke rustc");
    assert!(
        output.status.success(),
        "rustc failed for {tag}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    binary
}

fn run_generated(binary: &Path, language: &str, input: &str) -> Output {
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

fn assert_streams_match(
    binary: &Path,
    lexicon: &Lexicon,
    language: &str,
    inputs: &[String],
) -> (usize, usize) {
    let mut compared = 0usize;
    let mut fallback = 0usize;
    for input in inputs {
        let generated = run_generated(binary, language, input);
        let interpreter = lexicon.tokenize(language, None, input);
        if generated.status.success() {
            let actual = String::from_utf8(generated.stdout).expect("utf8");
            let actual = actual.trim_end();
            let interpreter = interpreter.unwrap_or_else(|error| {
                panic!(
                    "{language}: generated succeeded but interpreter failed on {input:?}: {error}"
                )
            });
            let expected = interpreter.canonical_json();
            assert_eq!(
                actual, expected,
                "{language}: byte mismatch on input {input:?}"
            );
            compared += 1;
        } else {
            assert_eq!(
                generated.status.code(),
                Some(2),
                "{language}: unexpected generated failure on {input:?}: {}",
                String::from_utf8_lossy(&generated.stderr)
            );
            let stderr = String::from_utf8_lossy(&generated.stderr);
            assert!(
                stderr.contains("Unsupported"),
                "{language}: expected explicit Unsupported error, got {stderr}"
            );
            if let Ok(stream) = interpreter {
                let recovered = stream.diagnostics.iter().any(|diagnostic| {
                    diagnostic.code == "parse-recovery" || diagnostic.code == "parse-failed"
                });
                assert!(
                    recovered,
                    "{language}: generated fell back but interpreter parsed {input:?} cleanly"
                );
            }
            fallback += 1;
        }
    }
    (compared, fallback)
}

fn combined_request(dir: &Path, languages: &[String]) -> CodegenRequest {
    let mut sources: BTreeMap<String, LanguageSource> = BTreeMap::new();
    for language in languages {
        let request = load_request(
            &grammar_path(dir, language),
            &classification_path(dir, language),
            Some(language),
            Some(dir),
            true,
        )
        .unwrap_or_else(|error| panic!("load {language}: {error}"));
        for source in request.languages {
            sources.entry(source.language.clone()).or_insert(source);
        }
    }
    CodegenRequest {
        main_language: languages[0].clone(),
        languages: sources.into_values().collect(),
    }
}

#[test]
fn byte_identical_generated_vs_interpreter_across_artifact_corpus() {
    let Some(dir) = artifacts_dir() else {
        return;
    };
    let available = discover_languages(&dir);
    if available.is_empty() {
        return;
    }
    let selected = selected_languages(&available);
    assert!(!selected.is_empty(), "no languages selected from corpus");

    // Batch languages so one generated module stays a reasonable size even
    // for a full-corpus sweep (`SEMALUME_DIFFERENTIAL_ALL=1`).
    let mut batches: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_atoms = 0usize;
    for language in &selected {
        let atoms = atom_count(&dir, language);
        if !current.is_empty() && current_atoms + atoms > 8000 {
            batches.push(std::mem::take(&mut current));
            current_atoms = 0;
        }
        current.push(language.clone());
        current_atoms += atoms;
    }
    if !current.is_empty() {
        batches.push(current);
    }

    let inputs: Vec<String> = SAMPLE_INPUTS
        .iter()
        .map(|value| (*value).to_string())
        .collect();
    let mut total_compared = 0usize;
    let mut total_fallback = 0usize;
    for (batch_index, batch) in batches.iter().enumerate() {
        let request = combined_request(&dir, batch);
        let source = generate(&request)
            .unwrap_or_else(|error| panic!("generate batch {batch_index} ({batch:?}): {error}"));
        let binary = compile_generated(&format!("corpus-batch-{batch_index}"), &source);
        for language in batch {
            let mut lexicon = Lexicon::new();
            lexicon
                .load_language_with_embedded(
                    language,
                    &grammar_path(&dir, language),
                    &classification_path(&dir, language),
                )
                .unwrap_or_else(|error| panic!("load interpreter {language}: {error}"));
            let (compared, fallback) = assert_streams_match(&binary, &lexicon, language, &inputs);
            total_compared += compared;
            total_fallback += fallback;
        }
    }
    assert!(
        total_compared > 0,
        "corpus differential compared no accepted inputs"
    );
    eprintln!(
        "corpus differential: {} languages, {total_compared} accepted comparisons, {total_fallback} explicit fallbacks",
        selected.len()
    );
}

// ---------------------------------------------------------------------------
// Synthetic grammars (no artifact corpus needed)
// ---------------------------------------------------------------------------

fn named(name: &str, atom: usize) -> Value {
    json!({"Named": {"name": name, "atom": atom}})
}

fn sealed_pair(language: &str, atoms: Value, root: usize, bindings: Value) -> (String, String) {
    let source_hash = "0".repeat(64);
    let mut parg = json!({
        "bindings": null,
        "version": "1.0.0",
        "grammar": "Synth",
        "shape": "parsanol-tree/v2",
        "schema_version": "1.0.0",
        "binding_version": 1,
        "entries": {
            "main": {
                "root": "document",
                "grammar": {"atoms": atoms, "root": root},
                "bindings": []
            }
        },
        "preprocess": {},
        "tables": {},
        "default_entry": "main",
        "render": {},
        "derive": {},
        "source_hash": source_hash,
        "edition": 2
    });
    let checksum = canonical::checksum(&parg, &["checksum", "byte_checksum"]);
    parg["checksum"] = Value::String(checksum.clone());
    let mut classification = json!({
        "bindings": bindings,
        "compiler": {"name": "semalume-ruby", "version": "0.1.0"},
        "defaults": {
            "invalid_role": "invalid",
            "modifiers": [],
            "role": "text",
            "unparsed_role": "unparsed",
            "whitespace_role": "whitespace"
        },
        "embedded": [],
        "grammar": {
            "checked_entries": ["main"],
            "checksum": checksum,
            "entry": "main",
            "file": format!("{language}.parg"),
            "source_hash": format!("sha256:{source_hash}")
        },
        "kind": "semalume.semantics",
        "language": language,
        "schema_version": "1.0.0",
        "source": {"file": format!("{language}.smls"), "hash": format!("sha256:{source_hash}")},
        "vocabulary_version": "1.0.0"
    });
    let classification_checksum = canonical::checksum(&classification, &["checksum"]);
    classification["checksum"] = Value::String(classification_checksum);
    (
        serde_json::to_string(&parg).expect("serialize parg"),
        serde_json::to_string(&classification).expect("serialize classification"),
    )
}

fn bindings_for(names: &[&str]) -> Value {
    Value::Array(
        names
            .iter()
            .map(|name| {
                json!({
                    "kind": "rule",
                    "selector": name,
                    "role": format!("role.{name}"),
                    "modifiers": []
                })
            })
            .collect(),
    )
}

fn synthetic_languages() -> Vec<(String, String, String, Vec<String>)> {
    let mut languages = Vec::new();

    // State core: StateSet/StateMatch/Push/Peek/Pop/Copy/Eq/Inc/Count/Dec.
    let state_core_atoms = json!([
        {"Str": {"pattern": "A"}},
        {"StateSet": {"slot": "s", "value": "A"}},
        {"StateMatch": {"slot": "s"}},
        named("m", 2),
        {"Str": {"pattern": "|"}},
        {"StatePush": {"slot": "q", "value": "xy"}},
        {"StatePeek": {"slot": "q"}},
        named("peek", 6),
        {"StatePop": {"slot": "q"}},
        named("pop", 8),
        {"StateCopy": {"src": "s", "dst": "c"}},
        {"StateEq": {"slot": "c", "value": "A"}},
        {"StateInc": {"slot": "n"}},
        {"StateCount": {"slot": "n", "value": 1}},
        {"StateDec": {"slot": "n"}},
        {"StateCount": {"slot": "n", "value": 0}},
        {"Sequence": {"atoms": [1, 3]}},
        named("set_match", 16),
        {"Sequence": {"atoms": [5, 7, 9]}},
        named("stack", 18),
        {"Sequence": {"atoms": [10, 11, 12, 13, 14, 15]}},
        named("counter", 20),
        {"Sequence": {"atoms": [17, 4, 19, 21]}}
    ]);
    let state_core_bindings = bindings_for(&["m", "peek", "pop", "set_match", "stack", "counter"]);
    let (grammar, classification) = sealed_pair(
        "synth_state_core",
        state_core_atoms,
        22,
        state_core_bindings,
    );
    languages.push((
        "synth_state_core".to_string(),
        grammar,
        classification,
        vec![
            "A|xyxy".to_string(),
            "A|xy".to_string(),
            "A".to_string(),
            "A|xyxyxy".to_string(),
        ],
    ));

    // StateSwitch arm/default selection.
    let switch_atoms = json!([
        {"Str": {"pattern": "1"}},
        named("branch_one", 0),
        {"Str": {"pattern": "2"}},
        named("branch_other", 2),
        {"StateSet": {"slot": "ctx", "value": "one"}},
        {"StateSwitch": {
            "slot": "ctx",
            "arms": {"one": "branch_one"},
            "default": "branch_other",
            "arm_targets": {"branch_one": 1},
            "default_target": 3
        }},
        {"StateSet": {"slot": "ctx", "value": "other"}},
        {"Sequence": {"atoms": [4, 5]}},
        {"Sequence": {"atoms": [6, 5]}},
        {"Alternative": {"atoms": [7, 8]}}
    ]);
    let switch_bindings = bindings_for(&["branch_one", "branch_other"]);
    let (grammar, classification) = sealed_pair("synth_switch", switch_atoms, 9, switch_bindings);
    languages.push((
        "synth_switch".to_string(),
        grammar,
        classification,
        vec!["1".to_string(), "2".to_string(), "3".to_string()],
    ));

    // State rollback across a failed ordered-choice branch.
    let rollback_atoms = json!([
        {"Str": {"pattern": "y"}},
        named("ok", 0),
        {"StateSet": {"slot": "ctx", "value": "one"}},
        {"Str": {"pattern": "x"}},
        {"Sequence": {"atoms": [2, 3]}},
        {"StateEq": {"slot": "ctx", "value": "base"}},
        {"Sequence": {"atoms": [5, 1]}},
        {"Alternative": {"atoms": [4, 6]}},
        {"StateSet": {"slot": "ctx", "value": "base"}},
        {"Sequence": {"atoms": [8, 7]}}
    ]);
    let rollback_bindings = bindings_for(&["ok"]);
    let (grammar, classification) =
        sealed_pair("synth_rollback", rollback_atoms, 9, rollback_bindings);
    languages.push((
        "synth_rollback".to_string(),
        grammar,
        classification,
        vec!["y".to_string(), "x".to_string(), "z".to_string()],
    ));

    // Lookbehind Literal.
    let literal_atoms = json!([
        {"Str": {"pattern": "a"}},
        named("first", 0),
        {"Lookbehind": {"look": {"Literal": {"count": 1, "pattern": "a"}}, "positive": true}},
        {"Str": {"pattern": "b"}},
        named("second", 3),
        {"Sequence": {"atoms": [1, 2, 4]}}
    ]);
    let literal_bindings = bindings_for(&["first", "second"]);
    let (grammar, classification) = sealed_pair(
        "synth_lookbehind_literal",
        literal_atoms,
        5,
        literal_bindings,
    );
    languages.push((
        "synth_lookbehind_literal".to_string(),
        grammar,
        classification,
        vec!["ab".to_string(), "ac".to_string(), "bb".to_string()],
    ));

    // Lookbehind Regex (positive and negative).
    let regex_atoms = json!([
        {"Re": {"pattern": "[a-z]"}},
        named("letter", 0),
        {"Lookbehind": {"look": {"Regex": {"source": "[a-z]"}}, "positive": true}},
        {"Re": {"pattern": "[0-9]"}},
        named("digit", 3),
        {"Sequence": {"atoms": [1, 2, 4]}}
    ]);
    let regex_bindings = bindings_for(&["letter", "digit"]);
    let (grammar, classification) =
        sealed_pair("synth_lookbehind_regex", regex_atoms, 5, regex_bindings);
    languages.push((
        "synth_lookbehind_regex".to_string(),
        grammar,
        classification,
        vec!["a1".to_string(), "aA".to_string(), "11".to_string()],
    ));

    let negative_atoms = json!([
        {"Lookbehind": {"look": {"Regex": {"source": "[a-z]"}}, "positive": false}},
        {"Re": {"pattern": "[0-9]"}},
        named("digit", 1),
        {"Sequence": {"atoms": [0, 2]}}
    ]);
    let negative_bindings = bindings_for(&["digit"]);
    let (grammar, classification) = sealed_pair(
        "synth_lookbehind_negative",
        negative_atoms,
        3,
        negative_bindings,
    );
    languages.push((
        "synth_lookbehind_negative".to_string(),
        grammar,
        classification,
        vec!["1".to_string(), "a1".to_string()],
    ));

    // Capture + state equality + scope isolation.
    let capture_atoms = json!([
        {"Str": {"pattern": "abc"}},
        {"Capture": {"name": "cap", "atom": 0}},
        {"StateEq": {"slot": "cap", "value": "abc"}},
        named("capped", 1),
        {"Sequence": {"atoms": [3, 2]}},
        {"Scope": {"atom": 4}},
        {"Str": {"pattern": "xyz"}},
        named("tail", 6),
        {"Sequence": {"atoms": [5, 7]}}
    ]);
    let capture_bindings = bindings_for(&["capped", "tail"]);
    let (grammar, classification) =
        sealed_pair("synth_capture", capture_atoms, 8, capture_bindings);
    languages.push((
        "synth_capture".to_string(),
        grammar,
        classification,
        vec!["abcxyz".to_string(), "abc".to_string(), "ab".to_string()],
    ));

    // Unicode property classes, Unicode case folding, and lookahead.
    let unicode_atoms = json!([
        {"Re": {"pattern": "(?i:\u{e9})"}},
        named("accent", 0),
        {"Re": {"pattern": "[\\p{L}]"}},
        named("letter", 2),
        {"Lookahead": {"atom": 1, "positive": false}},
        {"Sequence": {"atoms": [4, 3]}},
        {"Alternative": {"atoms": [1, 5]}},
        {"Repetition": {"atom": 6, "min": 0, "max": null, "tag": "Repetition"}},
        named("doc", 7)
    ]);
    let unicode_bindings = bindings_for(&["accent", "letter", "doc"]);
    let (grammar, classification) =
        sealed_pair("synth_unicode", unicode_atoms, 8, unicode_bindings);
    languages.push((
        "synth_unicode".to_string(),
        grammar,
        classification,
        vec![
            "\u{e9}\u{c9}abc".to_string(),
            "\u{c9}\u{e9}".to_string(),
            "a\u{e9}x".to_string(),
        ],
    ));

    // StateShift (FIFO queue), StateMatchAscii, expr-form state writes.
    let shift_atoms = json!([
        {"StatePush": {"slot": "q", "value": "a"}},
        {"StatePush": {"slot": "q", "value": "b"}},
        {"StateShift": {"slot": "q"}},
        named("first", 2),
        {"StateShift": {"slot": "q"}},
        named("second", 4),
        {"Sequence": {"atoms": [0, 1, 3, 5]}}
    ]);
    let shift_bindings = bindings_for(&["first", "second"]);
    let (grammar, classification) =
        sealed_pair("synth_state_shift", shift_atoms, 6, shift_bindings);
    languages.push((
        "synth_state_shift".to_string(),
        grammar,
        classification,
        vec!["ab".to_string(), "ba".to_string(), "".to_string()],
    ));

    let ascii_atoms = json!([
        {"StateSet": {"slot": "s", "value": "abc"}},
        {"StateMatchAscii": {"slot": "s"}},
        named("match", 1),
        {"Sequence": {"atoms": [0, 2]}}
    ]);
    let ascii_bindings = bindings_for(&["match"]);
    let (grammar, classification) =
        sealed_pair("synth_state_ascii", ascii_atoms, 3, ascii_bindings);
    languages.push((
        "synth_state_ascii".to_string(),
        grammar,
        classification,
        vec!["ABC".to_string(), "abc".to_string(), "ab".to_string()],
    ));

    let expr_atoms = json!([
        {"Str": {"pattern": "ab"}},
        {"StateSet": {"slot": "s", "expr": 0}},
        {"StateMatch": {"slot": "s"}},
        named("echo", 2),
        {"Str": {"pattern": "cd"}},
        {"StatePush": {"slot": "q", "expr": 4}},
        {"StatePeek": {"slot": "q"}},
        named("peek", 6),
        {"StatePop": {"slot": "q"}},
        named("pop", 8),
        {"Sequence": {"atoms": [1, 3]}},
        {"Sequence": {"atoms": [5, 7, 9]}},
        {"Sequence": {"atoms": [10, 11]}}
    ]);
    let expr_bindings = bindings_for(&["echo", "peek", "pop"]);
    let (grammar, classification) = sealed_pair("synth_state_expr", expr_atoms, 12, expr_bindings);
    languages.push((
        "synth_state_expr".to_string(),
        grammar,
        classification,
        vec![
            "ababcdcdcd".to_string(),
            "abab".to_string(),
            "cdcdcd".to_string(),
        ],
    ));

    // Ignore (Nil result) and Cut.
    let ignore_atoms = json!([
        {"Str": {"pattern": "a"}},
        {"Ignore": {"atom": 0}},
        "Cut",
        {"Str": {"pattern": "b"}},
        named("tail", 3),
        {"Sequence": {"atoms": [1, 2, 4]}}
    ]);
    let ignore_bindings = bindings_for(&["tail"]);
    let (grammar, classification) =
        sealed_pair("synth_ignore_cut", ignore_atoms, 5, ignore_bindings);
    languages.push((
        "synth_ignore_cut".to_string(),
        grammar,
        classification,
        vec!["ab".to_string(), "a".to_string()],
    ));

    languages
}

#[test]
fn synthetic_constructs_match_interpreter() {
    let languages = synthetic_languages();
    let sources: Vec<LanguageSource> = languages
        .iter()
        .map(
            |(language, grammar_json, classification_json, _)| LanguageSource {
                language: language.clone(),
                grammar_json: grammar_json.clone(),
                classification_json: classification_json.clone(),
            },
        )
        .collect();
    let request = CodegenRequest {
        main_language: languages[0].0.clone(),
        languages: sources,
    };
    let source = generate(&request).expect("generate synthetic languages");
    let binary = compile_generated("synthetic-constructs", &source);

    for (language, grammar_json, classification_json, inputs) in &languages {
        let mut lexicon = Lexicon::new();
        lexicon
            .load_language_from_json(language, grammar_json, classification_json)
            .unwrap_or_else(|error| panic!("load synthetic {language}: {error}"));
        let (compared, fallback) = assert_streams_match(&binary, &lexicon, language, inputs);
        assert!(
            compared > 0,
            "{language}: no accepted synthetic comparisons ({fallback} fallbacks)"
        );
    }
}
