#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use semalume_codegen::{load_request, CodegenRequest, LanguageSource};

pub fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub fn fixture_dir(language: &str) -> PathBuf {
    manifest_dir()
        .join("tests")
        .join("fixtures")
        .join("languages")
        .join(language)
}

pub fn fixture_grammar(language: &str) -> PathBuf {
    fixture_dir(language).join(format!("{language}.parg.json"))
}

pub fn fixture_classification(language: &str) -> PathBuf {
    fixture_dir(language).join(format!("{language}.smls.json"))
}

pub fn fixture_request(language: &str, include_embedded: bool) -> CodegenRequest {
    load_request(
        &fixture_grammar(language),
        &fixture_classification(language),
        Some(language),
        None,
        include_embedded,
    )
    .expect("load fixture request")
}

pub fn fixture_sources(language: &str) -> Vec<LanguageSource> {
    let grammar_json =
        std::fs::read_to_string(fixture_grammar(language)).expect("read fixture grammar");
    let classification_json = std::fs::read_to_string(fixture_classification(language))
        .expect("read fixture classification");
    vec![LanguageSource {
        language: language.to_string(),
        grammar_json,
        classification_json,
    }]
}

pub fn corpus_path(language: &str) -> PathBuf {
    manifest_dir()
        .join("tests")
        .join("fixtures")
        .join("corpus")
        .join(format!("{language}.json"))
}

pub fn load_corpus(language: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(corpus_path(language)).expect("read corpus");
    serde_json::from_str(&text).expect("parse corpus")
}

/// Generates and compiles a standalone driver wrapping `source`. The driver
/// reads `language`, `entry` (may be empty), and the input text from stdin and
/// prints the canonical token-stream JSON.
pub fn compile_generated(tag: &str, source: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("semalume-codegen-tests")
        .join(tag);
    std::fs::create_dir_all(&root).expect("create test build dir");
    let generated = root.join("generated.rs");
    let driver = root.join("driver.rs");
    let binary = root.join("driver");
    std::fs::write(&generated, source).expect("write generated source");
    let driver_source = "\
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
";
    std::fs::write(&driver, driver_source).expect("write driver");
    let rustc = rustc_path();
    let output = Command::new(rustc)
        .arg("--edition=2021")
        .arg(&driver)
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("invoke rustc");
    assert!(
        output.status.success(),
        "rustc failed for {tag}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    binary
}

pub fn rustc_path() -> String {
    if let Ok(rustc) = std::env::var("RUSTC") {
        if !rustc.is_empty() {
            return rustc;
        }
    }
    // Prefer the rustc next to the cargo that built this test when PATH does
    // not expose the toolchain.
    if let Ok(cargo) = std::env::var("CARGO") {
        let candidate = Path::new(&cargo).with_file_name("rustc");
        if candidate.exists() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "rustc".to_string()
}

pub fn run_generated(binary: &Path, language: &str, entry: Option<&str>, input: &str) -> Output {
    let mut child = Command::new(binary)
        .arg(language)
        .arg(entry.unwrap_or(""))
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
