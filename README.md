# semalume-codegen

Semalume/PARG grammar to Rust source code generation — the compiled backend
for hot highlighting paths. It consumes sealed Semalume artifacts
(`*.parg.json` grammar + `*.smls.json` classification) and emits a standalone
Rust module (no dependencies beyond `std`) that tokenizes and classifies input
with the same total-coverage token stream as the `semalume-rs` interpreter on
the accepted subset.

The generator never emits approximate code for unsupported constructs: both
generation-time subset violations and runtime parser recovery fail with an
explicit `Unsupported { construct, detail }` error so callers can fall back to
the interpreter.

## CLI

```sh
cargo run -- generate \
  --grammar tests/fixtures/languages/json/json.parg.json \
  --classification tests/fixtures/languages/json/json.smls.json \
  --output target/generated/json.rs
```

Options:

- `--grammar G`, `--classification C` — sealed PARG (`parsanol-tree/v2`) and
  classification (`semalume.semantics`, schema `1.0.0`) artifacts.
- `--language ID` — optional id override (must match `classification.language`).
- `--languages-dir DIR` — root directory for embedded-language resolution
  (`DIR/<lang>/<lang>.{parg,smls}.json` or `DIR/<lang>.{parg,smls}.json`).
  Default resolution mirrors `semalume-rs`: sibling files first, then
  `<parent>/<embedded>/<embedded>.{parg,smls}.json`.
- `--no-embedded` — do not link embedded languages. The generated runtime then
  emits `embedded-language-missing` diagnostics at delegation points, matching
  the interpreter with an unloaded embedded language.
- `--output FILE` — write the module to `FILE` (stdout when omitted).
- `version`.

The loader verifies canonical envelope checksums (classification excluding
`checksum`; PARG excluding `checksum`, `byte_checksum`), schema/shape, and
grammar/semantics pairing before compiling.

## Library

```rust
use semalume_codegen::{generate, load_request};

let request = load_request(
    std::path::Path::new("tests/fixtures/languages/json/json.parg.json"),
    std::path::Path::new("tests/fixtures/languages/json/json.smls.json"),
    Some("json"),
    None,
    true,
)?;
let source = generate(&request)?;
```

- `load_request` resolves the main pair plus the embedded-language closure from
  sibling directories (or `languages_dir`) and builds a `CodegenRequest`.
- `generate(&CodegenRequest)` verifies and compiles every language in the
  request into one deterministic, readable, rustfmt/clippy-clean Rust module.
  Language tables are emitted in sorted id order, so request order never
  affects the output.
- Errors (`CodegenError`): `Unsupported { construct, detail }` for constructs
  outside the subset; `InvalidArtifact { detail }` for malformed artifacts,
  checksum mismatches, or pairing errors; `Io` / `Json` for loading failures.

## Generated module API

```rust
pub const LANGUAGE: &str; // main language id
pub const ENTRY: &str;    // default entry point
pub fn tokenize(input: &str) -> Result<TokenStream, Error>;
pub fn tokenize_with_entry(entry: Option<&str>, input: &str) -> Result<TokenStream, Error>;
pub fn tokenize_language(language: &str, entry: Option<&str>, input: &str)
    -> Result<TokenStream, Error>;
pub struct Token { offset, length, line, column, role, modifiers, language }
pub struct Diagnostic { code, severity, message, rule, offset, end_offset, line, column, end_line, end_column }
pub struct TokenStream { language, entry, tokens, diagnostics }
impl TokenStream { pub fn to_json(&self) -> String; } // canonical JSON, semalume-rs compatible
pub enum Error { Unsupported { construct: String, detail: String } }
```

The generated code implements:

- Strict PEG parsing for the accepted PARG atoms with parser-compatible
  consume-all threading, ordered alternatives, greedy repetition/`Maybe`, and
  lookahead.
- Parslet-compatible shape transformation (including parsanol's interned-key
  identity behaviour and duplicate-key overwrite at JSON materialization) so
  extracted leaf paths/captures/spans match `semalume-rs::tokenize`.
- Static role/modifier binding dispatch compiled per language: path bindings
  (`kind "path"`) beat rule bindings (`kind "rule"`, matched against the leaf
  capture), first occurrence wins on ties, modifiers are sorted and deduped,
  and defaults apply when no binding matches. Default modifiers are kept in
  artifact order for gap tokens.
- Leaf overlap resolution (shortest span wins, duplicates deduped, invalid
  spans diagnosed), canonical total-coverage gap policy (`whitespace`,
  `unparsed`, `invalid` + `recovered`), work-token ordering/overlap diagnostics.
- Embedded-language dispatch compiled from the classification's `embedded`
  entries (rule or path selector, first match wins), delegation with
  `max_depth` and cycle detection (`embedded-depth-limit`), missing-language
  diagnostics (`embedded-language-missing`), and `language` tagging of nested
  tokens. Linked embedded languages are tokenizable through
  `tokenize_language`.
- Line/column calculation with UTF-32 columns over `\n` line starts, and
  canonical JSON serialization byte-identical to
  `semalume_rs::TokenStream::canonical_json`.

## Accepted subset

The generated subset now covers every construct used by the checked-in
acceptance fixtures and by all 561 sealed language artifacts in the workspace
corpus (`build/artifacts/languages`): all 561 artifacts pass generation, and
the differential suite verifies byte-for-byte agreement with the
`semalume-rs` interpreter on a representative corpus sample by default
(`SEMALUME_DIFFERENTIAL_ALL=1` for the full sweep).

### PARG atoms

- `Str` — literal byte match.
- `Re` — decoded at generation time through `regex-syntax` (the same HIR the
  `regex` crate runs) into fixed-width character classes. Supported:
  - single Unicode scalar classes written as a class (`[...]`, ranges,
    `\xHH`/`\x{H...}`/`\u{...}` escapes, optional `^` negation), including
    shorthand classes (`\d`, `\D`, `\s`, `\S`, `\w`, `\W`, `.`) and Unicode
    property classes (`\p{L}`, `\p{Nd}`, `\p{Zs}`, ...);
  - fixed-width case-insensitive literals (`(?i:literal)`), including Unicode
    simple case folding (`(?i:é)` matches `É`) and escaped punctuation;
  - any fixed sequence of such classes, and capturing groups that wrap them.
  - Repetition, alternation, anchors, look-around and byte classes inside a
    `Re` pattern are rejected with `Unsupported { construct: "Re", .. }`.
- `Sequence`, `Alternative`, `Repetition` (`tag: Repetition | Maybe`),
  `Named`, `Entity`, `Lookahead` (`positive` true/false).
- `Lookbehind` — both `Literal { count, pattern }` (fixed byte window) and
  `Regex { source }` (end-anchored pattern searched in the preceding text),
  positive and negative. The regex source uses the same fixed-width `Re`
  subset; errors are reported as `Unsupported { construct: "Lookbehind", .. }`.
- `WordBoundary` — PARG `\b` / `\B` zero-width predicate using the documented
  `\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}` word set.
- `Capture`, `Scope`, `Ignore`, `Cut`.
- Runtime state atoms: `StateSet` (literal or expression form), `StatePush`
  (literal or expression), `StatePop`, `StatePeek`, `StateShift`, `StateInc`,
  `StateDec`, `StateCount`, `StateCopy`, `StateEq`, `StateMatch`,
  `StateMatchAscii`, and `StateSwitch` (arm/default targets resolved at
  generation time from `arm_targets`/`default_target` or the `Named` rule
  index).

### Parsing semantics

- Strict PEG parsing with parser-compatible consume-all threading and ordered
  choice/backtracking. State writes roll back through the same generational
  scope discipline as parsanol: sequences, alternatives, repetitions and
  lookaheads isolate writes and restore them on failure; captures/lookahead
  results are discarded as in the interpreter.
- Memoization matches parsanol's `ParserAnalysis`: pure atoms use the plain
  `(atom, position, consume_all)` memo, state-reading atoms use a memo keyed
  by the visible state signature, and state/capture-writing subtrees bypass
  the memo (a replay must never skip a write). All internal maps use a fast
  non-cryptographic hasher.
- Parse trees live in a flat arena (`NodeId` handles), so memo hits and the
  parslet shape transformation copy IDs instead of deep-cloning subtrees.
  Character-class tables are deduplicated across the whole generated module.
- Parslet-compatible shape transformation (including parsanol's interned-key
  identity behaviour and duplicate-key overwrite at JSON materialization) so
  extracted leaf paths/captures/spans match `semalume-rs::tokenize`.
- Static role/modifier binding dispatch compiled per language: path bindings
  (`kind "path"`) beat rule bindings (`kind "rule"`, matched against the leaf
  capture), first occurrence wins on ties, modifiers are sorted and deduped,
  and defaults apply when no binding matches. Default modifiers are kept in
  artifact order for gap tokens.
- Leaf overlap resolution (shortest span wins, duplicates deduped, invalid
  spans diagnosed), canonical total-coverage gap policy (`whitespace`,
  `unparsed`, `invalid` + `recovered`), work-token ordering/overlap diagnostics.
- Embedded-language dispatch compiled from the classification's `embedded`
  entries (rule or path selector, first match wins), delegation with
  `max_depth` and cycle detection (`embedded-depth-limit`), missing-language
  diagnostics (`embedded-language-missing`), and `language` tagging of nested
  tokens. Linked embedded languages are tokenizable through
  `tokenize_language`.
- Line/column calculation with UTF-32 columns over `\n` line starts, and
  canonical JSON serialization byte-identical to
  `semalume_rs::TokenStream::canonical_json`.

### Classification

- `kind: "semalume.semantics"`, `schema_version: "1.0.0"`, checksum/pairing
  verification, one or more entries (default entry = `classification.grammar.entry`).
- Every `defaults` field (`role`, `whitespace_role`, `unparsed_role`,
  `invalid_role` defaulting to `"invalid"`, `modifiers`).
- Bindings of kind `rule` or `path` (any other kind is `Unsupported`).
- Embedded declarations with `selector_kind` `rule`/`path` (or omitted; `.`
  in the selector implies path, matching `semalume-rs`), `max_depth`
  (default 4), and missing embedded languages left unresolved (runtime
  diagnostic, as in the interpreter).

### PARG envelopes, preprocess/tables, recovery

PARG envelopes must be `shape: "parsanol-tree/v2"` with a verified checksum.
Non-empty `preprocess` / `tables` sections and entry-level `bindings` fields
are accepted and carried through envelope validation: they feed PARG
`parse_and_bind` in other runtimes and are never consulted by the tokenizer
(matching `semalume-rs::Lexicon::tokenize`). A non-empty entry `resync`
(recovery grammar) is still reported as `Unsupported { construct: "resync" }`.

Atoms outside the subset (`LazyRepetition`, `Constant`, `Trivia`,
`TriviaCapture`, `Dynamic`, `Custom`, `CustomRef`, or unknown variants), unknown
entry/grammar fields, general `Re` syntax, unknown binding kinds, or an
unsupported `schema_version`/`shape` are reported as
`Unsupported { construct, detail }` by the generator.

### Runtime fallback contract

On a strict parse failure the generated runtime returns
`Error::Unsupported { construct: "parse-recovery", .. }` instead of emitting
approximate tokens; the caller is expected to fall back to `semalume-rs` for
that input. Parser recursion/scope-limit aborts return
`construct: "recursion-limit"`; unknown entries/languages return
`construct: "unknown-entry"` / `"unknown-language"`. Accepted parses always
produce total-coverage token streams (gaps, overlaps, diagnostics included).

## Integration with semalume-rs

`semalume-rs` can load a generated module when available and fall back to the
interpreter for anything the generated subset does not cover:

1. Generate the module at build time (e.g. `semalume-codegen generate ...`)
   or call the library (`load_request` + `generate`) from a build step.
2. Compile the generated source as a module in the consumer crate and call
   `generated::tokenize(&input)` or
   `generated::tokenize_language(language, entry, &input)`.
3. On `Err(generated::Error::Unsupported { construct, .. })` — especially
   `construct == "parse-recovery"` — delegate that call to
   `semalume_rs::Lexicon::tokenize`. `TokenStream::to_json()` emits canonical
   JSON byte-identical to `semalume_rs::TokenStream::canonical_json()`, so the
   two backends can be compared or mixed without stream conversion.
4. At generation time, `CodegenError::Unsupported { construct, detail }`
   identifies an artifact outside the subset; keep using the interpreter for
   that language and record the construct for the per-release supported-subset
   notes.

Generated modules are standalone (`std` only) and expose only `Token`,
`Diagnostic`, `TokenStream`, `Error`, `LANGUAGE`, `ENTRY`, `tokenize`,
`tokenize_with_entry`, and `tokenize_language`; they perform no artifact I/O.

## Tests and fixtures

- `tests/generate.rs` — deterministic output, language-order independence,
  embedded closure resolution, snapshot of the checked-in generated sample
  (`tests/fixtures/generated/json.rs`), Lookbehind fixture support, preprocess/
  tables/entry-bindings acceptance, and explicit `Unsupported` /
  `InvalidArtifact` diagnostics (unsupported atom, general regex, resync,
  binding kind, checksum mismatch, pairing mismatch).
- `tests/compile_and_run.rs` — generates and compiles standalone Rust drivers
  for `plaintext`, `diff`, `json`, `http` (+ embedded), then compares their
  canonical output against the interpreter golden corpus in
  `tests/fixtures/corpus/*.json`. Covers malformed-input explicit fallback,
  missing embedded languages, depth limits, and path-binding precedence /
  modifier normalization.
- `differential-tests/` (excluded workspace member, depends on
  `semalume = { path = "../../semalume-rs" }`) — live byte-identical
  differential tests against the `semalume` interpreter:
  - `tests/differential.rs`: fixture corpora, synthetic binding precedence,
    missing-embedded, depth-limit, Lookbehind fixture, and explicit
    unsupported-construct contract.
  - `tests/corpus_differential.rs`:
    - `byte_identical_generated_vs_interpreter_across_artifact_corpus` sweeps
      sealed language artifacts from `SEMALUME_ARTIFACTS_DIR` or the sibling
      `../build/artifacts/languages` directory. Missing artifacts skip
      gracefully (CI without the sibling repo stays green). By default it runs
      a deterministic representative sample (`output`, `plaintext`,
      `unixconfig`, `diff`, `roboconf_graph`, `json`, `http`, `gap`, `tex`,
      `smali`, `isbl`, `lua`, `awk`, `devicetree`, `bsl`), batching languages
      into combined generated modules. Set `SEMALUME_DIFFERENTIAL_LANGUAGES=a,b`
      for an explicit list or `SEMALUME_DIFFERENTIAL_ALL=1` for the full
      corpus sweep.
    - `synthetic_constructs_match_interpreter` builds small sealed artifacts
      in-memory covering every state atom (including state rollback across
      failed alternatives), Lookbehind Literal/Regex, Capture/Scope, Ignore/
      Cut, WordBoundary, Unicode property classes and Unicode case folding.

  Run:

  ```sh
  cargo test --manifest-path differential-tests/Cargo.toml
  SEMALUME_ARTIFACTS_DIR=/path/to/artifacts/languages \
    cargo test --manifest-path differential-tests/Cargo.toml --test corpus_differential
  ```

  The root test suite is self-contained (checked-in sealed fixtures and golden
  streams), so CI does not require the sibling repo.
- `benches/tokenize.rs` — std-only generated-runtime benchmark (codegen cold
  generation, generated cold start, steady state). Run `cargo bench --bench
  tokenize`.
- `differential-tests/benches/tokenize.rs` — interpreter vs generated cold
  start and steady-state comparison; gates on byte-identical output and
  asserts the compiled matcher is faster than the interpreter in steady state
  (the runtime prints the speedup factor; the arena-based matcher is roughly
  1.5x faster on the JSON acceptance document). Run `cargo bench
  --manifest-path differential-tests/Cargo.toml --bench tokenize`.

Regenerate the checked-in sample or fixtures after generator changes:

```sh
cargo run -- generate \
  --grammar tests/fixtures/languages/json/json.parg.json \
  --classification tests/fixtures/languages/json/json.smls.json \
  --output tests/fixtures/generated/json.rs
```

CI (`.github/workflows/ci.yml`) runs `cargo fmt --check`, `cargo clippy
--all-targets --all-features -- -D warnings`, `cargo test`, generates an
`http` sample via the CLI, checks it with `rustfmt --check`, lints/builds it as
a standalone crate with `clippy -D warnings`, and runs the generated-runtime
benchmark smoke test.

## Supported subset by release

- **0.1.0** — acceptance fixtures only: `Str`, single-character `Re` classes
  and ASCII `(?i:...)` literals, `Sequence`, `Alternative`, `Repetition`,
  `Named`, `Entity`, `Lookahead`; empty PARG `preprocess`/`tables`.
- **Unreleased (issue #5, current)** — full corpus subset: regex HIR decoding
  (`\p{...}` Unicode properties, shorthand classes, Unicode case folding,
  fixed class sequences), `Lookbehind` (`Literal` + `Regex`), `WordBoundary`,
  `Capture`/`Scope`/`Ignore`/`Cut`, all runtime state atoms including
  `StateSwitch`/`StateSet` expression forms and `StateMatchAscii`, state-aware
  memoization and rollback scopes, arena-based parse tree (≈1.5x interpreter
  steady-state speedup on the JSON benchmark), preprocess/tables/entry-binding
  tolerance, corpus differential test runner, and synthetic construct tests.

## Roadmap / current limits

- Parser recovery (resync, partial captures, journaled recovery spans) is
  outside the generated subset and returns explicit `parse-recovery`
  `Unsupported` errors for interpreter fallback; non-empty entry `resync`
  grammars are rejected at generation time.
- General regex atoms with repetition/alternation/anchors/look-around are not
  compiled; `Re` patterns must decode to a fixed sequence of character
  classes.
- `LazyRepetition`, `Constant`, `Trivia`/`TriviaCapture`, `Dynamic`,
  `Custom`/`CustomRef` atoms are rejected with explicit `Unsupported`
  diagnostics. PARG `preprocess`/`tables` are accepted for artifact
  compatibility but their binding pipeline (`parse_and_bind`) is not compiled
  (the tokenizer does not use them).
- Generated modules are single-language-closure exports (no runtime artifact
  loading); multi-bundle/cache resolution stays in the interpreter/CLI layer.
- No DFA/token-scan specialization yet; the generated matcher uses the
  arena-based packrat parser with state-aware memoization and compiles the
  grammar tables, Unicode classes, and role bindings as static Rust data.
