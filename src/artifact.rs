//! Sealed Semalume artifact loading and envelope verification.
//!
//! This mirrors the checks `semalume-rs` performs on load: canonical checksum
//! verification for the classification (`semalume.semantics`) envelope and the
//! PARG (`parsanol-tree/v2`) envelope, plus grammar/semantics pairing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canonical;
use crate::error::CodegenError;

const SUPPORTED_CLASSIFICATION_SCHEMA: &str = "1.0.0";
const SUPPORTED_PARG_SHAPE: &str = "parsanol-tree/v2";

#[derive(Debug, Clone, Deserialize)]
pub struct CompilerInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GrammarRef {
    pub file: String,
    pub entry: String,
    pub checksum: String,
    pub source_hash: String,
    #[serde(default)]
    pub checked_entries: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SourceRef {
    pub file: String,
    pub hash: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Defaults {
    pub role: String,
    pub whitespace_role: String,
    pub unparsed_role: String,
    #[serde(default = "default_invalid_role")]
    pub invalid_role: String,
    #[serde(default)]
    pub modifiers: Vec<String>,
}

fn default_invalid_role() -> String {
    "invalid".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct Binding {
    pub kind: String,
    pub selector: String,
    pub role: String,
    #[serde(default)]
    pub modifiers: Vec<String>,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Embed {
    pub selector: String,
    #[serde(default)]
    pub selector_kind: Option<String>,
    pub language: String,
    pub entry: String,
    #[serde(default = "default_depth")]
    pub max_depth: usize,
}

fn default_depth() -> usize {
    4
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct LanguageRef {
    pub language: String,
    pub entry: String,
}

fn default_needle() -> String {
    "other".to_string()
}

fn default_style() -> String {
    "auto".to_string()
}

/// Lexer composition declared by a semantics package: Pygments
/// `DelegatingLexer` (`delegating`) or `LiterateLexer` (`literate`).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DelegateDocument {
    Delegating {
        root: LanguageRef,
        language: LanguageRef,
        #[serde(default = "default_needle")]
        needle: String,
    },
    Literate {
        base: LanguageRef,
        tex: LanguageRef,
        #[serde(default = "default_style")]
        style: String,
    },
}

impl DelegateDocument {
    /// Every referenced language/entry pair needed to run this delegate.
    pub fn references(&self) -> Vec<&LanguageRef> {
        match self {
            DelegateDocument::Delegating { root, language, .. } => vec![root, language],
            DelegateDocument::Literate { base, tex, .. } => vec![base, tex],
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClassificationDocument {
    pub kind: String,
    pub schema_version: String,
    pub language: String,
    pub vocabulary_version: String,
    pub compiler: CompilerInfo,
    pub grammar: GrammarRef,
    pub source: SourceRef,
    pub defaults: Defaults,
    pub bindings: Vec<Binding>,
    #[serde(default)]
    pub embedded: Vec<Embed>,
    #[serde(default)]
    pub delegate: Option<DelegateDocument>,
    pub checksum: String,
}

#[derive(Debug, Clone)]
pub struct PargGrammar {
    pub atoms: Vec<Value>,
    pub root: usize,
}

#[derive(Debug, Clone)]
pub struct PargEntry {
    pub root_rule: Option<String>,
    pub grammar: PargGrammar,
}

#[derive(Debug, Clone)]
pub struct PargDocument {
    pub entries: BTreeMap<String, PargEntry>,
    pub default_entry: Option<String>,
    pub checksum: String,
    pub source_hash: String,
}

#[derive(Debug, Clone)]
pub struct LanguageArtifact {
    pub language: String,
    pub parg: PargDocument,
    pub classification: ClassificationDocument,
}

/// Parses a classification artifact just enough to discover its language id
/// and embedded language declarations (used by the loader before full
/// verification of every artifact).
#[derive(Debug, Clone, Deserialize)]
pub struct ClassificationDiscovery {
    pub language: String,
    #[serde(default)]
    pub embedded: Vec<Embed>,
    #[serde(default)]
    pub delegate: Option<DelegateDocument>,
}

pub fn discover_classification(
    classification_json: &str,
) -> Result<ClassificationDiscovery, CodegenError> {
    let value: Value = serde_json::from_str(classification_json)?;
    verify_envelope_checksum(&value, &["checksum"], "classification")?;
    Ok(serde_json::from_value(value)?)
}

pub fn load_artifact(
    language_id: &str,
    grammar_json: &str,
    classification_json: &str,
) -> Result<LanguageArtifact, CodegenError> {
    let classification_value: Value = serde_json::from_str(classification_json)?;
    let kind = classification_value
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| CodegenError::invalid("classification artifact is missing kind"))?;
    if kind != "semalume.semantics" {
        return Err(CodegenError::invalid(format!(
            "classification artifact kind is {kind:?}, expected \"semalume.semantics\""
        )));
    }
    let schema = classification_value
        .get("schema_version")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CodegenError::invalid("classification artifact is missing schema_version")
        })?;
    if schema != SUPPORTED_CLASSIFICATION_SCHEMA {
        return Err(CodegenError::unsupported(
            "schema_version",
            format!(
                "classification schema_version {schema:?} (supported: {SUPPORTED_CLASSIFICATION_SCHEMA:?})"
            ),
        ));
    }
    verify_envelope_checksum(&classification_value, &["checksum"], "classification")?;
    let classification: ClassificationDocument = serde_json::from_value(classification_value)?;

    let parg_value: Value = serde_json::from_str(grammar_json)?;
    let shape = parg_value
        .get("shape")
        .and_then(Value::as_str)
        .ok_or_else(|| CodegenError::invalid("PARG artifact is missing shape"))?;
    if shape != SUPPORTED_PARG_SHAPE {
        return Err(CodegenError::unsupported(
            "shape",
            format!("PARG shape {shape:?} (supported: {SUPPORTED_PARG_SHAPE:?})"),
        ));
    }
    verify_envelope_checksum(&parg_value, &["checksum", "byte_checksum"], "PARG")?;
    let parg = parse_parg(parg_value)?;

    if classification.language != language_id {
        return Err(CodegenError::invalid(format!(
            "classification language {:?} does not match requested language {language_id:?}",
            classification.language
        )));
    }
    if classification.grammar.checksum != parg.checksum {
        return Err(CodegenError::invalid(format!(
            "grammar pairing error: classification expects grammar checksum {}, loaded {}",
            classification.grammar.checksum, parg.checksum
        )));
    }
    let normalized_source_hash = format!("sha256:{}", parg.source_hash);
    if classification.grammar.source_hash != normalized_source_hash {
        return Err(CodegenError::invalid(format!(
            "grammar pairing error: classification expects grammar source_hash {}, loaded {}",
            classification.grammar.source_hash, normalized_source_hash
        )));
    }
    if !parg.entries.contains_key(&classification.grammar.entry) {
        return Err(CodegenError::invalid(format!(
            "unknown entry: {}",
            classification.grammar.entry
        )));
    }

    Ok(LanguageArtifact {
        language: language_id.to_string(),
        parg,
        classification,
    })
}

fn verify_envelope_checksum(
    value: &Value,
    excluded: &[&str],
    what: &str,
) -> Result<(), CodegenError> {
    let stored = value
        .get("checksum")
        .and_then(Value::as_str)
        .ok_or_else(|| CodegenError::invalid(format!("{what} artifact is missing checksum")))?;
    let computed = canonical::checksum(value, excluded);
    if stored != computed {
        return Err(CodegenError::invalid(format!(
            "{what} artifact checksum mismatch: stored {stored}, computed {computed}"
        )));
    }
    Ok(())
}

fn parse_parg(value: Value) -> Result<PargDocument, CodegenError> {
    let object = value
        .as_object()
        .ok_or_else(|| CodegenError::invalid("PARG artifact is not a JSON object"))?;

    // `preprocess` and `tables` feed PARG *bindings* (parse_and_bind); the
    // tokenization pipeline (`semalume-rs::Lexicon::tokenize`) never consults
    // them, so non-empty sections are carried through the envelope checks
    // without affecting the compiled tokenizer. Recovery resync grammars are
    // still rejected explicitly below.
    for field in ["preprocess", "tables"] {
        if let Some(entry) = object.get(field) {
            if !(entry.is_null() || entry.is_object()) {
                return Err(CodegenError::invalid(format!(
                    "PARG `{field}` section is not a JSON object"
                )));
            }
        }
    }

    let checksum = object
        .get("checksum")
        .and_then(Value::as_str)
        .ok_or_else(|| CodegenError::invalid("PARG artifact is missing checksum"))?
        .to_string();
    let source_hash = object
        .get("source_hash")
        .and_then(Value::as_str)
        .ok_or_else(|| CodegenError::invalid("PARG artifact is missing source_hash"))?
        .to_string();
    let default_entry = object
        .get("default_entry")
        .and_then(Value::as_str)
        .map(str::to_string);
    let entries_value = object
        .get("entries")
        .and_then(Value::as_object)
        .ok_or_else(|| CodegenError::invalid("PARG artifact is missing entries"))?;
    if entries_value.is_empty() {
        return Err(CodegenError::invalid("PARG artifact has no entries"));
    }

    let mut entries = BTreeMap::new();
    for (name, entry_value) in entries_value {
        let entry_object = entry_value.as_object().ok_or_else(|| {
            CodegenError::invalid(format!("PARG entry {name:?} is not a JSON object"))
        })?;
        if let Some(extra) = entry_object.get("resync") {
            if !(extra.is_null() || extra.as_object().is_some_and(|map| map.is_empty())) {
                return Err(CodegenError::unsupported(
                    "resync",
                    format!("entry {name:?} declares a recovery resync grammar"),
                ));
            }
        }
        // Entry-level PARG bindings are metadata for `parse_and_bind`; the
        // tokenizer compiles the classification bindings instead. Accept any
        // well-formed value so artifacts carrying them still tokenize.
        if let Some(extra) = entry_object.get("bindings") {
            if !(extra.is_null() || extra.is_array() || extra.is_object()) {
                return Err(CodegenError::invalid(format!(
                    "entry {name:?} bindings field has an unsupported JSON type"
                )));
            }
        }
        for key in entry_object.keys() {
            if !matches!(key.as_str(), "root" | "grammar" | "bindings" | "resync") {
                return Err(CodegenError::unsupported(
                    "entry-field",
                    format!("entry {name:?} carries unsupported field {key:?}"),
                ));
            }
        }
        let grammar_value = entry_object
            .get("grammar")
            .and_then(Value::as_object)
            .ok_or_else(|| CodegenError::invalid(format!("entry {name:?} is missing grammar")))?;
        for key in grammar_value.keys() {
            if !matches!(key.as_str(), "atoms" | "root") {
                return Err(CodegenError::unsupported(
                    "grammar-field",
                    format!("entry {name:?} grammar carries unsupported field {key:?}"),
                ));
            }
        }
        let atoms = grammar_value
            .get("atoms")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                CodegenError::invalid(format!("entry {name:?} grammar is missing atoms"))
            })?
            .clone();
        let root = grammar_value
            .get("root")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                CodegenError::invalid(format!("entry {name:?} grammar is missing root"))
            })? as usize;
        if root >= atoms.len() {
            return Err(CodegenError::invalid(format!(
                "entry {name:?} grammar root {root} is out of range for {} atoms",
                atoms.len()
            )));
        }
        entries.insert(
            name.clone(),
            PargEntry {
                root_rule: entry_object
                    .get("root")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                grammar: PargGrammar { atoms, root },
            },
        );
    }

    Ok(PargDocument {
        entries,
        default_entry,
        checksum,
        source_hash,
    })
}
