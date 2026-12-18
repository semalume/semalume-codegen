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

Verified fixture languages (`tests/fixtures/languages`): `plaintext`, `diff`,
`json`, `http` (with embedded `json` and `plaintext`), plus `unixconfig` used
as an explicit unsupported-construct fixture. All accepted corpus inputs match
the interpreter byte-for-byte.

PARG atoms accepted:

- `Str` — literal byte match.
- `Re` — only single-character Unicode classes (`[...]` with literals, ranges,
  `\xHH`/`\x{H...}`/`\u{...}` escapes, optional `^` negation) and ASCII
  case-insensitive literals (`(?i:literal)`). General regex syntax is
  rejected with `Unsupported { construct: "Re", .. }`.
- `Sequence`, `Alternative`, `Repetition` (`tag: Repetition | Maybe`),
  `Named`, `Entity`, `Lookahead` (`positive` true/false).

Classification accepted:

- `kind: "semalume.semantics"`, `schema_version: "1.0.0"`, checksum/pairing
  verification, one or more entries (default entry = `classification.grammar.entry`).
- Every `defaults` field (`role`, `whitespace_role`, `unparsed_role`,
  `invalid_role` defaulting to `"invalid"`, `modifiers`).
- Bindings of kind `rule` or `path` (any other kind is `Unsupported`).
- Embedded declarations with `selector_kind` `rule`/`path` (or omitted; `.`
  in the selector implies path, matching `semalume-rs`), `max_depth`
  (default 4), and missing embedded languages left unresolved (runtime
  diagnostic, as in the interpreter).

PARG envelopes must be `shape: "parsanol-tree/v2"` with empty `preprocess`
and `tables` sections and no non-empty entry `resync`/PARG bindings. Any other
atom variant (`Lookbehind`, `Cut`, `Ignore`, `Trivia`, `TriviaCapture`,
`Constant`, `Capture`, `Scope`, `Dynamic`, state/match atoms, ...), unknown
entry/grammar fields, non-empty preprocessing/tables, unknown binding kinds,
or an unsupported `schema_version`/`shape` is reported as
`Unsupported { construct, detail }` by the generator.

### Runtime fallback contract

On a strict parse failure the generated runtime returns
`Error::Unsupported { construct: "parse-recovery", .. }` instead of emitting
approximate tokens; the caller is expected to fall back to `semalume-rs` for
that input. Parser recursion-limit aborts return
`construct: "recursion-limit"`; unknown entries/languages return
`construct: "unknown-entry"` / `"unknown-language"`. Accepted parses always
produce total-coverage token streams (gaps, overlaps, diagnostics included).

## Tests and fixtures

- `tests/generate.rs` — deterministic output, language-order independence,
  embedded closure resolution, snapshot of the checked-in generated sample
  (`tests/fixtures/generated/json.rs`), and explicit `Unsupported` /
  `InvalidArtifact` diagnostics (Lookbehind, general regex, preprocess,
  binding kind, checksum mismatch, pairing mismatch).
- `tests/compile_and_run.rs` — generates and compiles standalone Rust drivers
  for `plaintext`, `diff`, `json`, `http` (+ embedded), then compares their
  canonical output against the interpreter golden corpus in
  `tests/fixtures/corpus/*.json`. Covers malformed-input explicit fallback,
  missing embedded languages, depth limits, and path-binding precedence /
  modifier normalization.
- `differential-tests/` (excluded workspace member, depends on
  `semalume = { path = "../../semalume-rs" }`) — live byte-identical
  differential tests against the `semalume` interpreter on the same corpus,
  synthetic binding precedence, missing-embedded, and depth-limit cases. Run:

  ```sh
  cargo test --manifest-path differential-tests/Cargo.toml
  ```

  The root test suite is self-contained (checked-in sealed fixtures and golden
  streams), so CI does not require the sibling repo.
- `benches/tokenize.rs` — std-only generated-runtime benchmark (codegen cold
  generation, generated cold start, steady state). Run `cargo bench --bench
  tokenize`.
- `differential-tests/benches/tokenize.rs` — interpreter vs generated cold
  start and steady-state comparison, gated on byte-identical output and a
  regression ceiling. Run `cargo bench --manifest-path
  differential-tests/Cargo.toml --bench tokenize`.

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

## Roadmap / current limits

- Parser recovery (resync, partial captures, journaled recovery spans) is
  outside the generated subset and returns explicit `parse-recovery`
  `Unsupported` errors for interpreter fallback.
- General regex atoms and Unicode-property/shorthand classes are not compiled;
  only single-character classes and ASCII `(?i:...)` literals are accepted.
- Ordered/anchor/state/dynamic/capture/trivia/ignore/lookbehind atoms and
  non-empty PARG `preprocess`/`tables`/`resync` sections are rejected with
  `Unsupported` until implemented.
- No packrat memoization/DFA specialization yet; the generated parser uses
  memoized atom/position results. Work on compiled fast paths and compile-time
  benchmarking is incremental.
- Only the acceptance fixtures and their embedded closure have corpus golden
  coverage; expanding to the full language corpus is planned.
- Generated modules are single-language-closure exports (no runtime artifact
  loading); multi-bundle/cache resolution stays in the interpreter/CLI layer.
