//! Compiles verified sealed artifacts into a standalone Rust source module.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::artifact::{
    discover_classification, load_artifact, Binding, ClassificationDocument, Defaults, Embed,
    LanguageArtifact, PargDocument,
};
use crate::error::CodegenError;
use crate::regex_subset::{compile_re, CompiledRe};

const RUNTIME_TEMPLATE: &str = include_str!("../templates/runtime.rs.tmpl");
const LANGUAGE_DATA_MARKER: &str = "// __SEMALUME_CODEGEN_LANGUAGE_DATA__";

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
            for embed in discovery.embedded {
                if visited.contains(&embed.language) {
                    continue;
                }
                let candidates =
                    embedded_candidates(&current_classification, &embed.language, languages_dir);
                for (grammar_candidate, classification_candidate) in candidates {
                    if !grammar_candidate.exists() || !classification_candidate.exists() {
                        continue;
                    }
                    let grammar_json = std::fs::read_to_string(&grammar_candidate)?;
                    let classification_json = std::fs::read_to_string(&classification_candidate)?;
                    // Only accept a pair whose classification declares the
                    // embedded language id; otherwise keep searching.
                    let candidate_discovery = match discover_classification(&classification_json) {
                        Ok(discovery) => discovery,
                        Err(_) => continue,
                    };
                    if candidate_discovery.language != embed.language {
                        continue;
                    }
                    visited.insert(embed.language.clone());
                    let classification_path = classification_candidate.clone();
                    sources.push(LanguageSource {
                        language: embed.language.clone(),
                        grammar_json,
                        classification_json,
                    });
                    queue.push((embed.language.clone(), classification_path));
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

/// Generates the standalone Rust source module for the request.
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

    let mut compiled = Vec::with_capacity(by_language.len());
    for (language_id, artifact) in &by_language {
        compiled.push(compile_language(language_id, artifact)?);
    }

    let data = emit_language_data(&compiled, &request.main_language, &main_entry)?;
    let runtime = RUNTIME_TEMPLATE.replacen(LANGUAGE_DATA_MARKER, &data, 1);
    if runtime.contains(LANGUAGE_DATA_MARKER) {
        return Err(CodegenError::invalid(
            "runtime template marker replacement failed",
        ));
    }
    let linked: Vec<&str> = compiled
        .iter()
        .map(|language| language.id.as_str())
        .collect();
    let header = format!(
        "// @generated by semalume-codegen from sealed Semalume artifacts.\n\
         // Main language: {} (entry: {}). Linked languages: {}.\n\
         // Do not edit by hand; regenerate with `semalume-codegen generate`.\n\n",
        request.main_language,
        main_entry,
        linked.join(", ")
    );
    Ok(format!("{header}{}\n", runtime.trim_end()))
}

struct CompiledLanguage {
    id: String,
    entries: Vec<CompiledEntry>,
    default_entry: String,
    defaults: Defaults,
    bindings: Vec<CompiledBinding>,
    embeds: Vec<CompiledEmbed>,
}

struct CompiledEntry {
    name: String,
    root: usize,
    atoms: Vec<CompiledAtom>,
}

enum CompiledAtom {
    Str(String),
    StrIgnoreCase(String),
    CharClass(Vec<(u32, u32)>),
    Sequence(Vec<usize>),
    Alternative(Vec<usize>),
    Repetition {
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
}

struct CompiledBinding {
    kind: String,
    selector: String,
    role: String,
    modifiers: Vec<String>,
}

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
) -> Result<CompiledLanguage, CodegenError> {
    let classification: &ClassificationDocument = &artifact.classification;
    let parg: &PargDocument = &artifact.parg;
    let mut entries = Vec::with_capacity(parg.entries.len());
    for (name, entry) in &parg.entries {
        let atoms = compile_atoms(language_id, name, &entry.grammar.atoms, entry.grammar.root)?;
        entries.push(CompiledEntry {
            name: name.clone(),
            root: entry.grammar.root,
            atoms,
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
    })
}

fn compile_atoms(
    language_id: &str,
    entry_name: &str,
    atoms: &[Value],
    root: usize,
) -> Result<Vec<CompiledAtom>, CodegenError> {
    if root >= atoms.len() {
        return Err(CodegenError::invalid(format!(
            "language {language_id} entry {entry_name}: root {root} is out of range"
        )));
    }
    let atom_count = atoms.len();
    let mut compiled = Vec::with_capacity(atom_count);
    for (index, atom) in atoms.iter().enumerate() {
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
        let compiled_atom = match kind.as_str() {
            "Str" => CompiledAtom::Str(required_str("pattern")?),
            "Re" => {
                let pattern = required_str("pattern")?;
                match compile_re(&pattern) {
                    Ok(CompiledRe::CharClass(ranges)) => CompiledAtom::CharClass(ranges),
                    Ok(CompiledRe::AsciiIgnoreCase(literal)) => {
                        CompiledAtom::StrIgnoreCase(literal)
                    }
                    Err(reason) => {
                        return Err(CodegenError::unsupported(
                            "Re",
                            format!(
                                "language {language_id} entry {entry_name} atom {index}: {reason}"
                            ),
                        ));
                    }
                }
            }
            "Sequence" => CompiledAtom::Sequence(required_indices("atoms")?),
            "Alternative" => CompiledAtom::Alternative(required_indices("atoms")?),
            "Repetition" => {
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
                CompiledAtom::Repetition {
                    atom,
                    min,
                    max,
                    maybe,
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
                positive: payload
                    .get("positive")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| {
                        CodegenError::invalid(format!(
                            "language {language_id} entry {entry_name} atom {index}: Lookahead is missing positive"
                        ))
                    })?,
            },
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

fn rust_literal(value: &str) -> String {
    format!("{value:?}")
}

fn upper_ident(value: &str) -> String {
    let mut out = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

fn lower_ident(value: &str) -> String {
    let mut out = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

fn emit_language_data(
    languages: &[CompiledLanguage],
    main_language: &str,
    main_entry: &str,
) -> Result<String, CodegenError> {
    let mut out = String::new();
    out.push_str("/// Main language id compiled into this module.\n");
    out.push_str(&format!(
        "pub const LANGUAGE: &str = {};\n\n",
        rust_literal(main_language)
    ));
    out.push_str("/// Default entry point of the main language.\n");
    out.push_str(&format!(
        "pub const ENTRY: &str = {};\n\n",
        rust_literal(main_entry)
    ));

    for language in languages {
        let ident = upper_ident(&language.id);
        let fn_ident = lower_ident(&language.id);
        for entry in &language.entries {
            let entry_ident = upper_ident(&entry.name);
            out.push_str(&format!(
                "const ATOMS_{ident}_{entry_ident}: &[Atom] = &[\n"
            ));
            for atom in &entry.atoms {
                out.push_str("    ");
                out.push_str(&emit_atom(atom));
                out.push_str(",\n");
            }
            out.push_str("];\n\n");
        }
        if language.entries.len() == 1 {
            let entry = &language.entries[0];
            let entry_ident = upper_ident(&entry.name);
            out.push_str(&format!(
                "const ENTRIES_{ident}: &[EntrySpec] = &[EntrySpec {{\n    name: {},\n    root: {},\n    atoms: ATOMS_{ident}_{entry_ident},\n}}];\n\n",
                rust_literal(&entry.name),
                entry.root
            ));
        } else {
            out.push_str(&format!("const ENTRIES_{ident}: &[EntrySpec] = &[\n"));
            for entry in &language.entries {
                let entry_ident = upper_ident(&entry.name);
                out.push_str(&format!(
                    "    EntrySpec {{\n        name: {},\n        root: {},\n        atoms: ATOMS_{ident}_{entry_ident},\n    }},\n",
                    rust_literal(&entry.name),
                    entry.root
                ));
            }
            out.push_str("];\n\n");
        }

        out.push_str(&emit_bind_function(language, &fn_ident));
        out.push_str(&emit_embed_function(language, &fn_ident));

        out.push_str(&format!(
            "static LANG_{ident}: LanguageSpec = LanguageSpec {{\n\
             \x20   id: {},\n\
             \x20   entries: ENTRIES_{ident},\n\
             \x20   default_entry: {},\n\
             \x20   defaults: DefaultsSpec {{\n\
             \x20       role: {},\n\
             \x20       whitespace_role: {},\n\
             \x20       unparsed_role: {},\n\
             \x20       invalid_role: {},\n\
             \x20       modifiers: &[{}],\n\
             \x20   }},\n\
             \x20   bind: bind_{fn_ident},\n\
             \x20   embed: embed_{fn_ident},\n\
             }};\n\n",
            rust_literal(&language.id),
            rust_literal(&language.default_entry),
            rust_literal(&language.defaults.role),
            rust_literal(&language.defaults.whitespace_role),
            rust_literal(&language.defaults.unparsed_role),
            rust_literal(&language.defaults.invalid_role),
            language
                .defaults
                .modifiers
                .iter()
                .map(|value| rust_literal(value))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    out.push_str("fn language(id: &str) -> Option<&'static LanguageSpec> {\n");
    out.push_str("    match id {\n");
    for language in languages {
        let ident = upper_ident(&language.id);
        out.push_str(&format!(
            "        {} => Some(&LANG_{ident}),\n",
            rust_literal(&language.id)
        ));
    }
    out.push_str("        _ => None,\n");
    out.push_str("    }\n");
    out.push_str("}\n");
    Ok(out)
}

fn emit_atom(atom: &CompiledAtom) -> String {
    match atom {
        CompiledAtom::Str(pattern) => format!("Atom::Str({})", rust_literal(pattern)),
        CompiledAtom::StrIgnoreCase(literal) => {
            format!("Atom::StrIgnoreCase({})", rust_literal(literal))
        }
        CompiledAtom::CharClass(ranges) => {
            let body = ranges
                .iter()
                .map(|(start, end)| format!("({start}u32, {end}u32)"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("Atom::CharClass(&[{body}])")
        }
        CompiledAtom::Sequence(atoms) => format!("Atom::Sequence({})", emit_indices(atoms)),
        CompiledAtom::Alternative(atoms) => {
            format!("Atom::Alternative({})", emit_indices(atoms))
        }
        CompiledAtom::Repetition {
            atom,
            min,
            max,
            maybe,
        } => {
            let max = match max {
                Some(value) => format!("Some({value})"),
                None => "None".to_string(),
            };
            let tag = if *maybe { "Maybe" } else { "Repetition" };
            format!(
                "Atom::Repetition {{\n        atom: {atom},\n        min: {min},\n        max: {max},\n        tag: RepetitionTag::{tag},\n    }}"
            )
        }
        CompiledAtom::Named { name, atom } => {
            format!(
                "Atom::Named {{\n        name: {},\n        atom: {atom},\n    }}",
                rust_literal(name)
            )
        }
        CompiledAtom::Entity { atom } => format!("Atom::Entity {{ atom: {atom} }}"),
        CompiledAtom::Lookahead { atom, positive } => {
            format!(
                "Atom::Lookahead {{\n        atom: {atom},\n        positive: {positive},\n    }}"
            )
        }
    }
}

fn emit_indices(indices: &[usize]) -> String {
    let body = indices
        .iter()
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!("&[{body}]")
}

fn emit_bind_function(language: &CompiledLanguage, fn_ident: &str) -> String {
    let mut path_bindings: BTreeMap<&str, &CompiledBinding> = BTreeMap::new();
    let mut rule_bindings: BTreeMap<&str, &CompiledBinding> = BTreeMap::new();
    for binding in &language.bindings {
        let map = if binding.kind == "path" {
            &mut path_bindings
        } else {
            &mut rule_bindings
        };
        map.entry(binding.selector.as_str()).or_insert(binding);
    }
    let mut out = String::new();
    let path_used = !path_bindings.is_empty();
    let rule_used = !rule_bindings.is_empty();
    let path_param = if path_used { "path" } else { "_path" };
    let capture_param = if rule_used { "capture" } else { "_capture" };
    out.push_str(&format!(
        "fn bind_{fn_ident}({path_param}: &str, {capture_param}: &str) -> (&'static str, &'static [&'static str]) {{\n"
    ));
    for (selector, binding) in &path_bindings {
        out.push_str(&format!("    if path == {} {{\n", rust_literal(selector)));
        out.push_str(&format!(
            "        return ({}, &[{}]);\n",
            rust_literal(&binding.role),
            binding
                .modifiers
                .iter()
                .map(|value| rust_literal(value))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        out.push_str("    }\n");
    }
    for (selector, binding) in &rule_bindings {
        out.push_str(&format!(
            "    if capture == {} {{\n",
            rust_literal(selector)
        ));
        out.push_str(&format!(
            "        return ({}, &[{}]);\n",
            rust_literal(&binding.role),
            binding
                .modifiers
                .iter()
                .map(|value| rust_literal(value))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        out.push_str("    }\n");
    }
    let mut default_modifiers = language.defaults.modifiers.clone();
    default_modifiers.sort();
    default_modifiers.dedup();
    out.push_str(&format!(
        "    ({}, &[{}])\n",
        rust_literal(&language.defaults.role),
        default_modifiers
            .iter()
            .map(|value| rust_literal(value))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    out.push_str("}\n\n");
    out
}

fn emit_embed_function(language: &CompiledLanguage, fn_ident: &str) -> String {
    let mut out = String::new();
    let ident = upper_ident(&language.id);
    if language.embeds.is_empty() {
        out.push_str(&format!(
            "fn embed_{fn_ident}(_path: &str, _capture: &str) -> Option<&'static EmbedSpec> {{\n    None\n}}\n\n"
        ));
        return out;
    }
    out.push_str(&format!("const EMBEDS_{ident}: &[EmbedSpec] = &[\n"));
    for embed in &language.embeds {
        let kind = if embed.path_selector {
            "EmbedKind::Path"
        } else {
            "EmbedKind::Rule"
        };
        out.push_str(&format!(
            "    EmbedSpec {{\n        selector: {},\n        kind: {kind},\n        language: {},\n        entry: {},\n        max_depth: {},\n    }},\n",
            rust_literal(&embed.selector),
            rust_literal(&embed.language),
            rust_literal(&embed.entry),
            embed.max_depth
        ));
    }
    out.push_str("];\n\n");
    let path_used = language.embeds.iter().any(|embed| embed.path_selector);
    let rule_used = language.embeds.iter().any(|embed| !embed.path_selector);
    let path_param = if path_used { "path" } else { "_path" };
    let capture_param = if rule_used { "capture" } else { "_capture" };
    out.push_str(&format!(
        "fn embed_{fn_ident}({path_param}: &str, {capture_param}: &str) -> Option<&'static EmbedSpec> {{\n"
    ));
    for (index, embed) in language.embeds.iter().enumerate() {
        let param = if embed.path_selector {
            "path"
        } else {
            "capture"
        };
        out.push_str(&format!(
            "    if {param} == {} {{\n        return Some(&EMBEDS_{ident}[{index}]);\n    }}\n",
            rust_literal(&embed.selector)
        ));
    }
    out.push_str("    None\n}\n\n");
    out
}
