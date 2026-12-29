//! Compiles verified sealed artifacts into a standalone Rust source module.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::artifact::{
    discover_classification, load_artifact, Binding, ClassificationDocument, Defaults,
    DelegateDocument, Embed, LanguageArtifact, PargDocument,
};
use crate::canonical;
use crate::error::CodegenError;
use crate::regex_subset::{compile_re, CompiledRe};

const PLAN_KIND: &str = "semalume.compiled-plan";
const PLAN_SCHEMA_VERSION: &str = "1.0.0";
const PLAN_FORMAT_VERSION: u32 = 1;

/// One sealed language artifact pair supplied to the generator.
#[derive(Debug, Clone)]
pub struct LanguageSource {
    pub language: String,
    pub grammar_json: String,
    pub classification_json: String,
}

/// Input to [`generate`]: the main language and every language artifact linked
/// into the generated module (the main language plus embedded languages that
/// were resolved).
#[derive(Debug, Clone)]
pub struct CodegenRequest {
    pub main_language: String,
    pub languages: Vec<LanguageSource>,
}

/// Loads the main artifact pair and, unless `include_embedded` is false,
/// resolves embedded languages from sibling/parent directories the same way
/// `semalume-rs`'s `Lexicon::load_language_with_embedded` does.
pub fn load_request(
    grammar_path: &Path,
    classification_path: &Path,
    language: Option<&str>,
    languages_dir: Option<&Path>,
    include_embedded: bool,
) -> Result<CodegenRequest, CodegenError> {
    let grammar_json = std::fs::read_to_string(grammar_path)?;
    let classification_json = std::fs::read_to_string(classification_path)?;
    let discovery = discover_classification(&classification_json)?;
    let main_language = match language {
        Some(requested) => {
            if requested != discovery.language {
                return Err(CodegenError::invalid(format!(
                    "classification language {:?} does not match requested language {requested:?}",
                    discovery.language
                )));
            }
            requested.to_string()
        }
        None => discovery.language.clone(),
    };

    let mut sources = vec![LanguageSource {
        language: main_language.clone(),
        grammar_json,
        classification_json,
    }];
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(main_language.clone());
    let mut queue: Vec<(String, PathBuf)> =
        vec![(main_language.clone(), classification_path.to_path_buf())];

    if include_embedded {
        while let Some((language_id, current_classification)) = queue.pop() {
            let discovery = if language_id == main_language {
                // Reuse the already parsed discovery for the main language.
                discover_classification(&sources[0].classification_json)?
            } else {
                let Some(index) = sources
                    .iter()
                    .position(|source| source.language == language_id)
                else {
                    continue;
                };
                discover_classification(&sources[index].classification_json)?
            };
            let mut dependencies: Vec<String> = discovery
                .embedded
                .iter()
                .map(|embed| embed.language.clone())
                .collect();
            if let Some(delegate) = &discovery.delegate {
                dependencies.extend(
                    delegate
                        .references()
                        .into_iter()
                        .map(|reference| reference.language.clone()),
                );
            }
            for dependency in dependencies {
                if visited.contains(&dependency) {
                    continue;
                }
                let candidates =
                    embedded_candidates(&current_classification, &dependency, languages_dir);
                for (grammar_candidate, classification_candidate) in candidates {
                    if !grammar_candidate.exists() || !classification_candidate.exists() {
                        continue;
                    }
                    let grammar_json = std::fs::read_to_string(&grammar_candidate)?;
                    let classification_json = std::fs::read_to_string(&classification_candidate)?;
                    // Only accept a pair whose classification declares the
                    // dependency language id; otherwise keep searching.
                    let candidate_discovery = match discover_classification(&classification_json) {
                        Ok(discovery) => discovery,
                        Err(_) => continue,
                    };
                    if candidate_discovery.language != dependency {
                        continue;
                    }
                    visited.insert(dependency.clone());
                    let classification_path = classification_candidate.clone();
                    sources.push(LanguageSource {
                        language: dependency.clone(),
                        grammar_json,
                        classification_json,
                    });
                    queue.push((dependency.clone(), classification_path));
                    break;
                }
            }
        }
    }

    Ok(CodegenRequest {
        main_language,
        languages: sources,
    })
}

fn embedded_candidates(
    current_classification: &Path,
    embedded_language: &str,
    languages_dir: Option<&Path>,
) -> Vec<(PathBuf, PathBuf)> {
    let mut candidates = Vec::new();
    if let Some(root) = languages_dir {
        candidates.push((
            root.join(embedded_language)
                .join(format!("{embedded_language}.parg.json")),
            root.join(embedded_language)
                .join(format!("{embedded_language}.smls.json")),
        ));
        candidates.push((
            root.join(format!("{embedded_language}.parg.json")),
            root.join(format!("{embedded_language}.smls.json")),
        ));
        return candidates;
    }
    let base = current_classification
        .parent()
        .unwrap_or_else(|| Path::new("."));
    candidates.push((
        base.join(format!("{embedded_language}.parg.json")),
        base.join(format!("{embedded_language}.smls.json")),
    ));
    if let Some(parent) = base.parent() {
        candidates.push((
            parent
                .join(embedded_language)
                .join(format!("{embedded_language}.parg.json")),
            parent
                .join(embedded_language)
                .join(format!("{embedded_language}.smls.json")),
        ));
    }
    candidates
}

/// Generates the canonical data-only `semalume.compiled-plan` JSON for the
/// request. The shared runtime lives in `semalume-rs`; this module only emits
/// verified plan data with provenance and a content checksum.
pub fn generate(request: &CodegenRequest) -> Result<String, CodegenError> {
    let mut by_language: BTreeMap<String, LanguageArtifact> = BTreeMap::new();
    for source in &request.languages {
        if source.language.is_empty() {
            return Err(CodegenError::invalid("language id must not be empty"));
        }
        if by_language.contains_key(&source.language) {
            return Err(CodegenError::invalid(format!(
                "duplicate artifact for language {:?}",
                source.language
            )));
        }
        let artifact = load_artifact(
            &source.language,
            &source.grammar_json,
            &source.classification_json,
        )?;
        if artifact.classification.language != source.language {
            return Err(CodegenError::invalid(format!(
                "classification language {:?} does not match source language {:?}",
                artifact.classification.language, source.language
            )));
        }
        by_language.insert(source.language.clone(), artifact);
    }
    let main = by_language.get(&request.main_language).ok_or_else(|| {
        CodegenError::invalid(format!("unknown main language {:?}", request.main_language))
    })?;
    let main_entry = main.classification.grammar.entry.clone();

    for (language_id, artifact) in &by_language {
        let Some(delegate) = &artifact.classification.delegate else {
            continue;
        };
        for reference in delegate.references() {
            let Some(target) = by_language.get(&reference.language) else {
                return Err(CodegenError::unsupported(
                    "delegate",
                    format!(
                        "language {language_id}: delegate language {:?} is not loaded",
                        reference.language
                    ),
                ));
            };
            if !target.parg.entries.contains_key(&reference.entry) {
                return Err(CodegenError::invalid(format!(
                    "language {language_id}: delegate entry `{}.{}` is not declared",
                    reference.language, reference.entry
                )));
            }
        }
    }

    let mut pool = ClassPool::default();
    let mut compiled = Vec::with_capacity(by_language.len());
    let mut sources = Vec::with_capacity(by_language.len());
    for (language_id, artifact) in &by_language {
        compiled.push(compile_language(language_id, artifact, &mut pool)?);
        sources.push(PlanSource {
            language: language_id.clone(),
            grammar_checksum: artifact.classification.grammar.checksum.clone(),
            semantics_checksum: artifact.classification.checksum.clone(),
            source_hash: artifact.classification.grammar.source_hash.clone(),
        });
    }

    let plan = PlanEnvelope {
        kind: PLAN_KIND.to_string(),
        schema_version: PLAN_SCHEMA_VERSION.to_string(),
        plan_format_version: PLAN_FORMAT_VERSION,
        codegen_version: env!("CARGO_PKG_VERSION").to_string(),
        main_language: request.main_language.clone(),
        main_entry,
        sources,
        char_classes: pool.tables,
        languages: compiled,
    };
    let mut value = serde_json::to_value(&plan)?;
    let checksum = canonical::checksum(&value, &["checksum"]);
    if let Value::Object(map) = &mut value {
        map.insert("checksum".to_string(), Value::String(checksum));
    }
    Ok(format!("{}\n", canonical::canonical_json(&value)))
}

#[derive(Serialize)]
struct PlanEnvelope {
    kind: String,
    schema_version: String,
    plan_format_version: u32,
    codegen_version: String,
    main_language: String,
    main_entry: String,
    sources: Vec<PlanSource>,
    char_classes: Vec<Vec<(u32, u32)>>,
    languages: Vec<CompiledLanguage>,
}

#[derive(Serialize)]
struct PlanSource {
    language: String,
    grammar_checksum: String,
    semantics_checksum: String,
    source_hash: String,
}

#[derive(Serialize)]
struct CompiledLanguage {
    id: String,
    entries: Vec<CompiledEntry>,
    default_entry: String,
    defaults: Defaults,
    bindings: Vec<CompiledBinding>,
    embeds: Vec<CompiledEmbed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    delegate: Option<DelegateDocument>,
}

#[derive(Serialize)]
struct CompiledEntry {
    name: String,
    root: usize,
    atoms: Vec<CompiledAtom>,
    /// Per-atom memoization mode: 0 = plain (atom, position, consume_all) memo,
    /// 1 = state-keyed memo, 2 = uncached (state/capture-writing subtree).
    /// Empty means every atom is plain.
    memo_modes: Vec<u8>,
}

#[derive(Serialize)]
enum CompiledAtom {
    Str(String),
    CharClass(usize),
    CharSeq(Vec<usize>),
    Sequence(Vec<usize>),
    Alternative(Vec<usize>),
    Repetition {
        atom: usize,
        min: usize,
        max: Option<usize>,
        maybe: bool,
    },
    LazyRepetition {
        atom: usize,
        min: usize,
        max: Option<usize>,
        maybe: bool,
    },
    Named {
        name: String,
        atom: usize,
    },
    Entity {
        atom: usize,
    },
    Lookahead {
        atom: usize,
        positive: bool,
    },
    LookbehindLiteral {
        count: usize,
        pattern: String,
        positive: bool,
    },
    LookbehindRegex {
        classes: Vec<usize>,
        positive: bool,
    },
    WordBoundary {
        class: usize,
        positive: bool,
    },
    Capture {
        name: String,
        atom: usize,
    },
    Scope {
        atom: usize,
    },
    Ignore {
        atom: usize,
    },
    Trivia {
        atom: usize,
    },
    Cut,
    StateSet {
        slot: String,
        value: Option<String>,
        expr: Option<usize>,
    },
    StatePush {
        slot: String,
        value: Option<String>,
        expr: Option<usize>,
    },
    StatePop {
        slot: String,
    },
    StatePeek {
        slot: String,
    },
    StateShift {
        slot: String,
    },
    StateInc {
        slot: String,
    },
    StateDec {
        slot: String,
    },
    StateCount {
        slot: String,
        value: i64,
    },
    StateCopy {
        src: String,
        dst: String,
    },
    StateEq {
        slot: String,
        value: String,
    },
    StateMatch {
        slot: String,
        ascii: bool,
    },
    StateSwitch {
        slot: String,
        arms: Vec<(String, usize)>,
        default: Option<usize>,
    },
}

/// Deduplicated pool of character-class range tables shared by every
/// compiled atom in the generated module.
#[derive(Default)]
struct ClassPool {
    tables: Vec<Vec<(u32, u32)>>,
    index: HashMap<Vec<(u32, u32)>, usize>,
}

impl ClassPool {
    fn intern(&mut self, ranges: Vec<(u32, u32)>) -> usize {
        if let Some(&id) = self.index.get(&ranges) {
            return id;
        }
        let id = self.tables.len();
        self.index.insert(ranges.clone(), id);
        self.tables.push(ranges);
        id
    }
}

const PARG_WORD_CLASS_PATTERN: &str = r"[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}]";

/// Computes the per-atom memoization modes mirroring parsanol's
/// `ParserAnalysis`:
///
/// - atoms that can reach a state write (`StateSet`, `StatePush`,
///   `StatePop`, `StateShift`, `StateInc`, `StateDec`, `StateCopy`) or a
///   capture write are never memoized, because a replay would skip the
///   write;
/// - atoms that can reach a state read (`StateMatch`, `StateSwitch`,
///   `StateEq`, `StateCount`, `StatePeek`, ...) are memoized keyed by the
///   visible state signature;
/// - everything else uses the plain (atom, position, consume_all) memo.
///
/// An empty result means the entry has no state-dependent atoms at all.
fn compute_memo_modes(atoms: &[CompiledAtom]) -> Vec<u8> {
    let write_dep = dependence_closure(
        atoms,
        |atom| {
            matches!(
                atom,
                CompiledAtom::StateSet { .. }
                    | CompiledAtom::StatePush { .. }
                    | CompiledAtom::StatePop { .. }
                    | CompiledAtom::StateShift { .. }
                    | CompiledAtom::StateInc { .. }
                    | CompiledAtom::StateDec { .. }
                    | CompiledAtom::StateCopy { .. }
            )
        },
        |_| false,
    );
    let dynamic_dep = dependence_closure(
        atoms,
        |atom| {
            matches!(
                atom,
                CompiledAtom::StateMatch { .. }
                    | CompiledAtom::StateSwitch { .. }
                    | CompiledAtom::StatePush { .. }
                    | CompiledAtom::StatePop { .. }
                    | CompiledAtom::StatePeek { .. }
                    | CompiledAtom::StateShift { .. }
                    | CompiledAtom::StateInc { .. }
                    | CompiledAtom::StateDec { .. }
                    | CompiledAtom::StateCount { .. }
                    | CompiledAtom::StateCopy { .. }
                    | CompiledAtom::StateEq { .. }
            )
        },
        |_| false,
    );
    let capture_dep = dependence_closure(
        atoms,
        |atom| matches!(atom, CompiledAtom::Capture { .. }),
        |atom| {
            matches!(
                atom,
                CompiledAtom::Scope { .. } | CompiledAtom::Lookahead { .. }
            )
        },
    );
    let mut modes = vec![0u8; atoms.len()];
    for (index, mode) in modes.iter_mut().enumerate() {
        *mode = if write_dep[index] || capture_dep[index] {
            2
        } else if dynamic_dep[index] {
            1
        } else {
            0
        };
    }
    if modes.iter().all(|&mode| mode == 0) {
        Vec::new()
    } else {
        modes
    }
}

fn dependence_closure(
    atoms: &[CompiledAtom],
    is_seed: impl Fn(&CompiledAtom) -> bool,
    is_barrier: impl Fn(&CompiledAtom) -> bool,
) -> Vec<bool> {
    let count = atoms.len();
    if !atoms.iter().any(&is_seed) {
        return vec![false; count];
    }
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (index, atom) in atoms.iter().enumerate() {
        if is_barrier(atom) {
            continue;
        }
        match atom {
            CompiledAtom::Sequence(children) | CompiledAtom::Alternative(children) => {
                for &child in children {
                    if child < count {
                        parents[child].push(index);
                    }
                }
            }
            CompiledAtom::Repetition { atom, .. }
            | CompiledAtom::LazyRepetition { atom, .. }
            | CompiledAtom::Named { atom, .. }
            | CompiledAtom::Entity { atom }
            | CompiledAtom::Lookahead { atom, .. }
            | CompiledAtom::Ignore { atom }
            | CompiledAtom::Trivia { atom }
            | CompiledAtom::Capture { atom, .. }
            | CompiledAtom::Scope { atom }
                if *atom < count =>
            {
                parents[*atom].push(index);
            }
            _ => {}
        }
    }
    let mut dependent = vec![false; count];
    let mut stack: Vec<usize> = atoms
        .iter()
        .enumerate()
        .filter_map(|(index, atom)| is_seed(atom).then_some(index))
        .collect();
    while let Some(index) = stack.pop() {
        if dependent[index] {
            continue;
        }
        dependent[index] = true;
        stack.extend(parents[index].iter().copied());
    }
    dependent
}

#[derive(Serialize)]
struct CompiledBinding {
    kind: String,
    selector: String,
    role: String,
    modifiers: Vec<String>,
}

#[derive(Serialize)]
struct CompiledEmbed {
    selector: String,
    path_selector: bool,
    language: String,
    entry: String,
    max_depth: usize,
}

fn compile_language(
    language_id: &str,
    artifact: &LanguageArtifact,
    pool: &mut ClassPool,
) -> Result<CompiledLanguage, CodegenError> {
    let classification: &ClassificationDocument = &artifact.classification;
    let parg: &PargDocument = &artifact.parg;
    let mut entries = Vec::with_capacity(parg.entries.len());
    for (name, entry) in &parg.entries {
        let atoms = compile_atoms(
            language_id,
            name,
            &entry.grammar.atoms,
            entry.grammar.root,
            pool,
        )?;
        let memo_modes = compute_memo_modes(&atoms);
        entries.push(CompiledEntry {
            name: name.clone(),
            root: entry.grammar.root,
            atoms,
            memo_modes,
        });
    }
    if !entries
        .iter()
        .any(|entry| entry.name == classification.grammar.entry)
    {
        return Err(CodegenError::invalid(format!(
            "classification entry {:?} is not declared in grammar entries",
            classification.grammar.entry
        )));
    }
    let bindings = compile_bindings(language_id, &classification.bindings)?;
    let embeds = compile_embeds(language_id, &classification.embedded)?;
    Ok(CompiledLanguage {
        id: language_id.to_string(),
        entries,
        default_entry: classification.grammar.entry.clone(),
        defaults: classification.defaults.clone(),
        bindings,
        embeds,
        delegate: classification.delegate.clone(),
    })
}

fn compile_atoms(
    language_id: &str,
    entry_name: &str,
    atoms: &[Value],
    root: usize,
    pool: &mut ClassPool,
) -> Result<Vec<CompiledAtom>, CodegenError> {
    if root >= atoms.len() {
        return Err(CodegenError::invalid(format!(
            "language {language_id} entry {entry_name}: root {root} is out of range"
        )));
    }
    let atom_count = atoms.len();
    // `StateSwitch` may reference rules by name on older artifacts; the
    // parser resolves them against the first `Named` atom with that name.
    let mut named_atoms: HashMap<String, usize> = HashMap::new();
    for (index, atom) in atoms.iter().enumerate() {
        if let Some(name) = atom
            .get("Named")
            .and_then(|named| named.get("name"))
            .and_then(Value::as_str)
        {
            named_atoms.entry(name.to_string()).or_insert(index);
        }
    }
    let mut compiled = Vec::with_capacity(atom_count);
    for (index, atom) in atoms.iter().enumerate() {
        if let Some(kind) = atom.as_str() {
            if kind == "Cut" {
                compiled.push(CompiledAtom::Cut);
                continue;
            }
            return Err(CodegenError::unsupported(
                kind,
                format!(
                    "language {language_id} entry {entry_name} atom {index}: PARG atom {kind:?} is outside the generated subset"
                ),
            ));
        }
        let object = atom.as_object().ok_or_else(|| {
            CodegenError::invalid(format!(
                "language {language_id} entry {entry_name} atom {index}: not an object"
            ))
        })?;
        if object.len() != 1 {
            return Err(CodegenError::invalid(format!(
                "language {language_id} entry {entry_name} atom {index}: expected one atom variant"
            )));
        }
        let (kind, payload) = object.iter().next().expect("one variant");
        if kind == "Cut" {
            if !(payload.is_null() || payload.as_object().is_some_and(|map| map.is_empty())) {
                return Err(CodegenError::invalid(format!(
                    "language {language_id} entry {entry_name} atom {index}: Cut takes no payload"
                )));
            }
            compiled.push(CompiledAtom::Cut);
            continue;
        }
        let payload = payload.as_object().ok_or_else(|| {
            CodegenError::invalid(format!(
                "language {language_id} entry {entry_name} atom {index}: payload is not an object"
            ))
        })?;
        let required_str = |field: &str| -> Result<String, CodegenError> {
            payload
                .get(field)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| {
                    CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: {kind} is missing string field {field:?}"
                    ))
                })
        };
        let required_bool = |field: &str| -> Result<bool, CodegenError> {
            payload
                .get(field)
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: {kind} is missing boolean field {field:?}"
                    ))
                })
        };
        let required_index = |field: &str| -> Result<usize, CodegenError> {
            let value = payload
                .get(field)
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: {kind} is missing index field {field:?}"
                    ))
                })?;
            let value = value as usize;
            if value >= atom_count {
                return Err(CodegenError::invalid(format!(
                    "language {language_id} entry {entry_name} atom {index}: {kind} references atom {value} out of range"
                )));
            }
            Ok(value)
        };
        let optional_index = |field: &str| -> Result<Option<usize>, CodegenError> {
            match payload.get(field) {
                None | Some(Value::Null) => Ok(None),
                Some(value) => {
                    let value = value.as_u64().ok_or_else(|| {
                        CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: {kind} field {field:?} is not an index"
                        ))
                    })? as usize;
                    if value >= atom_count {
                        return Err(CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: {kind} references atom {value} out of range"
                        )));
                    }
                    Ok(Some(value))
                }
            }
        };
        let optional_str = |field: &str| -> Result<Option<String>, CodegenError> {
            match payload.get(field) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(value)) => Ok(Some(value.clone())),
                Some(_) => Err(CodegenError::invalid(format!(
                    "language {language_id} entry {entry_name} atom {index}: {kind} field {field:?} is not a string"
                ))),
            }
        };
        let required_indices = |field: &str| -> Result<Vec<usize>, CodegenError> {
            let values = payload
                .get(field)
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: {kind} is missing array field {field:?}"
                    ))
                })?;
            let mut out = Vec::with_capacity(values.len());
            for value in values {
                let value = value.as_u64().ok_or_else(|| {
                    CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: {kind} has non-index entry"
                    ))
                })? as usize;
                if value >= atom_count {
                    return Err(CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: {kind} references atom {value} out of range"
                    )));
                }
                out.push(value);
            }
            Ok(out)
        };
        let compile_pattern =
            |construct: &str, pattern: &str| -> Result<CompiledRe, CodegenError> {
                compile_re(pattern).map_err(|reason| {
                    CodegenError::unsupported(
                        construct,
                        format!("language {language_id} entry {entry_name} atom {index}: {reason}"),
                    )
                })
            };
        let compiled_atom = match kind.as_str() {
            "Str" => CompiledAtom::Str(required_str("pattern")?),
            "Re" => {
                let pattern = required_str("pattern")?;
                let compiled_re = compile_pattern("Re", &pattern)?;
                match compiled_re {
                    CompiledRe::CharClass(ranges) => CompiledAtom::CharClass(pool.intern(ranges)),
                    CompiledRe::CharSeq(units) => {
                        if units.len() == 1 {
                            CompiledAtom::CharClass(
                                pool.intern(units.into_iter().next().expect("one unit")),
                            )
                        } else {
                            CompiledAtom::CharSeq(
                                units
                                    .into_iter()
                                    .map(|ranges| pool.intern(ranges))
                                    .collect(),
                            )
                        }
                    }
                }
            }
            "Sequence" => CompiledAtom::Sequence(required_indices("atoms")?),
            "Alternative" => CompiledAtom::Alternative(required_indices("atoms")?),
            "Repetition" | "LazyRepetition" => {
                let lazy = kind == "LazyRepetition";
                let atom = required_index("atom")?;
                let min = payload
                    .get("min")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: Repetition is missing min"
                        ))
                    })? as usize;
                let max = match payload.get("max") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(
                        value.as_u64().ok_or_else(|| {
                            CodegenError::invalid(format!(
                                "language {language_id} entry {entry_name} atom {index}: Repetition max is not an integer or null"
                            ))
                        })? as usize,
                    ),
                };
                let tag = payload
                    .get("tag")
                    .and_then(Value::as_str)
                    .unwrap_or("Repetition");
                let maybe = match tag {
                    "Repetition" => false,
                    "Maybe" => true,
                    other => {
                        return Err(CodegenError::unsupported(
                            "Repetition",
                            format!(
                                "language {language_id} entry {entry_name} atom {index}: unknown repetition tag {other:?}"
                            ),
                        ));
                    }
                };
                if let Some(max) = max {
                    if max < min {
                        return Err(CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: Repetition max {max} < min {min}"
                        )));
                    }
                }
                if lazy {
                    CompiledAtom::LazyRepetition {
                        atom,
                        min,
                        max,
                        maybe,
                    }
                } else {
                    CompiledAtom::Repetition {
                        atom,
                        min,
                        max,
                        maybe,
                    }
                }
            }
            "Named" => CompiledAtom::Named {
                name: required_str("name")?,
                atom: required_index("atom")?,
            },
            "Entity" => CompiledAtom::Entity {
                atom: required_index("atom")?,
            },
            "Lookahead" => CompiledAtom::Lookahead {
                atom: required_index("atom")?,
                positive: required_bool("positive")?,
            },
            "Lookbehind" => {
                let positive = required_bool("positive")?;
                let look = payload
                    .get("look")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: Lookbehind is missing look"
                        ))
                    })?;
                if look.len() != 1 {
                    return Err(CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: Lookbehind look must carry one variant"
                    )));
                }
                let (look_kind, look_payload) = look.iter().next().expect("one look variant");
                let look_payload = look_payload.as_object().ok_or_else(|| {
                    CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: Lookbehind look payload is not an object"
                    ))
                })?;
                match look_kind.as_str() {
                    "Literal" => {
                        let count = look_payload
                            .get("count")
                            .and_then(Value::as_u64)
                            .ok_or_else(|| {
                                CodegenError::invalid(format!(
                                    "language {language_id} entry {entry_name} atom {index}: Lookbehind Literal is missing count"
                                ))
                            })? as usize;
                        let pattern = look_payload
                            .get("pattern")
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                CodegenError::invalid(format!(
                                    "language {language_id} entry {entry_name} atom {index}: Lookbehind Literal is missing pattern"
                                ))
                            })?
                            .to_string();
                        CompiledAtom::LookbehindLiteral {
                            count,
                            pattern,
                            positive,
                        }
                    }
                    "Regex" => {
                        let source = look_payload
                            .get("source")
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                CodegenError::invalid(format!(
                                    "language {language_id} entry {entry_name} atom {index}: Lookbehind Regex is missing source"
                                ))
                            })?;
                        let compiled_re = compile_pattern("Lookbehind", source)?;
                        let classes = match compiled_re {
                            CompiledRe::CharClass(ranges) => vec![pool.intern(ranges)],
                            CompiledRe::CharSeq(units) => units
                                .into_iter()
                                .map(|ranges| pool.intern(ranges))
                                .collect(),
                        };
                        CompiledAtom::LookbehindRegex { classes, positive }
                    }
                    other => {
                        return Err(CodegenError::unsupported(
                            "Lookbehind",
                            format!(
                                "language {language_id} entry {entry_name} atom {index}: Lookbehind look {other:?} is outside the generated subset"
                            ),
                        ));
                    }
                }
            }
            "WordBoundary" => {
                let class = match compile_re(PARG_WORD_CLASS_PATTERN) {
                    Ok(CompiledRe::CharClass(ranges)) => pool.intern(ranges),
                    Ok(CompiledRe::CharSeq(units)) if units.len() == 1 => {
                        pool.intern(units.into_iter().next().expect("one unit"))
                    }
                    Ok(_) => {
                        return Err(CodegenError::invalid(
                            "internal error: PARG word class did not compile to a single class",
                        ));
                    }
                    Err(reason) => {
                        return Err(CodegenError::unsupported(
                            "WordBoundary",
                            format!(
                                "language {language_id} entry {entry_name} atom {index}: {reason}"
                            ),
                        ));
                    }
                };
                CompiledAtom::WordBoundary {
                    class,
                    positive: required_bool("positive")?,
                }
            }
            "Capture" => CompiledAtom::Capture {
                name: required_str("name")?,
                atom: required_index("atom")?,
            },
            "Scope" => CompiledAtom::Scope {
                atom: required_index("atom")?,
            },
            "Ignore" => CompiledAtom::Ignore {
                atom: required_index("atom")?,
            },
            "Trivia" => CompiledAtom::Trivia {
                atom: required_index("atom")?,
            },
            "Cut" => CompiledAtom::Cut,
            "StateSet" => {
                let slot = required_str("slot")?;
                let value = optional_str("value")?;
                let expr = optional_index("expr")?;
                if value.is_none() && expr.is_none() {
                    return Err(CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: StateSet carries neither a literal value nor an expression"
                    )));
                }
                CompiledAtom::StateSet { slot, value, expr }
            }
            "StatePush" => {
                let slot = required_str("slot")?;
                let value = optional_str("value")?;
                let expr = optional_index("expr")?;
                if value.is_none() && expr.is_none() {
                    return Err(CodegenError::invalid(format!(
                        "language {language_id} entry {entry_name} atom {index}: StatePush carries neither a literal value nor an expression"
                    )));
                }
                CompiledAtom::StatePush { slot, value, expr }
            }
            "StatePop" => CompiledAtom::StatePop {
                slot: required_str("slot")?,
            },
            "StatePeek" => CompiledAtom::StatePeek {
                slot: required_str("slot")?,
            },
            "StateShift" => CompiledAtom::StateShift {
                slot: required_str("slot")?,
            },
            "StateInc" => CompiledAtom::StateInc {
                slot: required_str("slot")?,
            },
            "StateDec" => CompiledAtom::StateDec {
                slot: required_str("slot")?,
            },
            "StateCount" => {
                let slot = required_str("slot")?;
                let value = payload
                    .get("value")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| {
                        CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: StateCount is missing integer value"
                        ))
                    })?;
                CompiledAtom::StateCount { slot, value }
            }
            "StateCopy" => CompiledAtom::StateCopy {
                src: required_str("src")?,
                dst: required_str("dst")?,
            },
            "StateEq" => CompiledAtom::StateEq {
                slot: required_str("slot")?,
                value: required_str("value")?,
            },
            "StateMatch" => CompiledAtom::StateMatch {
                slot: required_str("slot")?,
                ascii: false,
            },
            "StateMatchAscii" => CompiledAtom::StateMatch {
                slot: required_str("slot")?,
                ascii: true,
            },
            "StateSwitch" => {
                let slot = required_str("slot")?;
                let arms_object = payload
                    .get("arms")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: StateSwitch is missing arms"
                        ))
                    })?;
                let mut target_map: HashMap<String, usize> = HashMap::new();
                if let Some(targets) = payload.get("arm_targets").and_then(Value::as_object) {
                    for (rule, value) in targets {
                        let target = value.as_u64().ok_or_else(|| {
                            CodegenError::invalid(format!(
                                "language {language_id} entry {entry_name} atom {index}: StateSwitch arm target for {rule:?} is not an index"
                            ))
                        })? as usize;
                        if target >= atom_count {
                            return Err(CodegenError::invalid(format!(
                                "language {language_id} entry {entry_name} atom {index}: StateSwitch references atom {target} out of range"
                            )));
                        }
                        target_map.insert(rule.clone(), target);
                    }
                }
                let default_rule = optional_str("default")?;
                let default_target = optional_index("default_target")?;
                let mut arms = Vec::with_capacity(arms_object.len());
                for (value, rule_value) in arms_object {
                    let rule = rule_value.as_str().ok_or_else(|| {
                        CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: StateSwitch arm value is not a rule name"
                        ))
                    })?;
                    let target = target_map
                        .get(rule)
                        .copied()
                        .or_else(|| named_atoms.get(rule).copied());
                    let Some(target) = target else {
                        return Err(CodegenError::unsupported(
                            "StateSwitch",
                            format!(
                                "language {language_id} entry {entry_name} atom {index}: StateSwitch references unknown rule {rule:?}"
                            ),
                        ));
                    };
                    arms.push((value.clone(), target));
                }
                arms.sort_by(|left, right| left.0.cmp(&right.0));
                let default = match default_rule {
                    Some(rule) => {
                        let target = default_target
                            .or_else(|| target_map.get(&rule).copied())
                            .or_else(|| named_atoms.get(&rule).copied());
                        let Some(target) = target else {
                            return Err(CodegenError::unsupported(
                                "StateSwitch",
                                format!(
                                    "language {language_id} entry {entry_name} atom {index}: StateSwitch default references unknown rule {rule:?}"
                                ),
                            ));
                        };
                        Some(target)
                    }
                    None => None,
                };
                CompiledAtom::StateSwitch {
                    slot,
                    arms,
                    default,
                }
            }
            other => {
                return Err(CodegenError::unsupported(
                    other,
                    format!(
                        "language {language_id} entry {entry_name} atom {index}: PARG atom {other:?} is outside the generated subset"
                    ),
                ));
            }
        };
        compiled.push(compiled_atom);
    }
    Ok(compiled)
}

fn compile_bindings(
    language_id: &str,
    bindings: &[Binding],
) -> Result<Vec<CompiledBinding>, CodegenError> {
    let mut compiled = Vec::with_capacity(bindings.len());
    for (index, binding) in bindings.iter().enumerate() {
        if !matches!(binding.kind.as_str(), "rule" | "path") {
            return Err(CodegenError::unsupported(
                "binding",
                format!(
                    "language {language_id} binding {index}: selector kind {:?} is outside the generated subset",
                    binding.kind
                ),
            ));
        }
        let mut modifiers = binding.modifiers.clone();
        modifiers.sort();
        modifiers.dedup();
        compiled.push(CompiledBinding {
            kind: binding.kind.clone(),
            selector: binding.selector.clone(),
            role: binding.role.clone(),
            modifiers,
        });
    }
    Ok(compiled)
}

fn compile_embeds(language_id: &str, embeds: &[Embed]) -> Result<Vec<CompiledEmbed>, CodegenError> {
    let mut compiled = Vec::with_capacity(embeds.len());
    for (index, embed) in embeds.iter().enumerate() {
        let path_selector = match embed.selector_kind.as_deref() {
            Some("path") => true,
            Some("rule") => false,
            None => embed.selector.contains('.'),
            Some(other) => {
                return Err(CodegenError::unsupported(
                    "embedded-selector-kind",
                    format!(
                        "language {language_id} embedded[{index}]: selector_kind {other:?} is outside the generated subset"
                    ),
                ));
            }
        };
        compiled.push(CompiledEmbed {
            selector: embed.selector.clone(),
            path_selector,
            language: embed.language.clone(),
            entry: embed.entry.clone(),
            max_depth: embed.max_depth,
        });
    }
    Ok(compiled)
}
