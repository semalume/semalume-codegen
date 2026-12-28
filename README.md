# semalume-codegen

Semalume/PARG grammar to canonical compiled-plan generation — the compiled
backend data producer for hot highlighting paths. It consumes sealed Semalume
artifacts (`*.parg.json` grammar + `*.smls.json` classification) and emits a
deterministic, data-only `semalume.compiled-plan` JSON artifact that the shared
runtime in `semalume-rs` executes for all languages.

The generator never emits approximate plans for unsupported constructs: both
generation-time subset violations and runtime parser recovery fail with an
explicit `Unsupported { construct, detail }` error so callers can fall back to
the interpreter.

## CLI

```sh
cargo run -- generate \
  --grammar tests/fixtures/languages/json/json.parg.json \
  --classification tests/fixtures/languages/json/json.smls.json \
  --output target/generated/json.plan.json
```

Options:

- `--grammar G`, `--classification C` — sealed PARG (`parsanol-tree/v2`) and
  classification (`semalume.semantics`, schema `1.0.0`) artifacts.
- `--language ID` — optional id override (must match `classification.language`).
- `--languages-dir DIR` — root directory for embedded-language resolution
  (`DIR/<lang>/<lang>.{parg,smls}.json` or `DIR/<lang>.{parg,smls}.json`).
  Default resolution mirrors `semalume-rs`: sibling files first, then
  `<parent>/<embedded>/<embedded>.{parg,smls}.json`.
- `--no-embedded` — do not link embedded languages. The compiled runtime then
  emits `embedded-language-missing` diagnostics at delegation points, matching
  the interpreter with an unloaded embedded language.
- `--output FILE` — write canonical plan JSON to `FILE` (stdout when omitted).
- `version`.

The loader verifies canonical envelope checksums (classification excluding
`checksum`; PARG excluding `checksum`, `byte_checksum`), schema/shape, and
grammar/semantics pairing before compiling.

## Canonical plan format

`semalume.compiled-plan` schema `1.0.0`, `plan_format_version` `1`:

- `kind`, `schema_version`, `plan_format_version`, `codegen_version`
- `main_language`, `main_entry`
- `sources` — per-language provenance (`grammar_checksum`,
  `semantics_checksum`, `source_hash`)
- `char_classes` — deduplicated character-class range tables
- `languages` — sorted language plans with entries (`name`, `root`, `atoms`,
  `memo_modes`), `default_entry`, `defaults`, `bindings`, and `embeds`
- `checksum` — `sha256` over canonical JSON with `checksum` removed

Plans contain no local paths, no executable code, and are serialized as one
canonical JSON line with a trailing newline. Language tables are sorted by id
and bindings/classes are normalized, so request order never affects output.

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
let plan_json = generate(&request)?;
```

- `load_request` resolves the main pair plus the embedded-language closure from
  sibling directories (or `languages_dir`) and builds a `CodegenRequest`.
- `generate(&CodegenRequest)` verifies and compiles every language in the
  request into one canonical plan JSON document.
- Errors (`CodegenError`): `Unsupported { construct, detail }` for constructs
  outside the subset; `InvalidArtifact { detail }` for malformed artifacts,
  checksum mismatches, or pairing errors; `Io` / `Json` for loading failures.

## Runtime execution

`semalume-rs` provides the single shared compiled-plan runtime and embeds plans
for top registry languages (`json`, `markdown`, `adoc`, `ruby`, `python`,
`html`, `css`, `javascript`). It also loads plans from optional `compiled`
file roles in bundles/cache/registry data with checksum, schema, provenance,
and membership validation, falling back to the interpreter when a plan is
missing, unsupported, or a parse requires recovery.

The runtime implements:

- Strict PEG parsing for the accepted PARG atoms with parser-compatible
  consume-all threading, ordered alternatives, greedy repetition/`Maybe`,
  lazy repetition continuation semantics, truncation, and lookahead.
- Parslet-compatible shape transformation (including interned-key identity
  behaviour and duplicate-key overwrite at JSON materialization) so extracted
  leaf paths/captures/spans match `semalume-rs::tokenize`.
- Role/modifier binding dispatch: path bindings (`kind "path"`) beat rule
  bindings (`kind "rule"`, matched against the leaf capture), first occurrence
  wins on ties, modifiers are sorted and deduped, and defaults apply when no
  binding matches.
- Leaf overlap resolution (shortest span wins, duplicates deduped, invalid
  spans diagnosed), canonical total-coverage gap policy (`whitespace`,
  `unparsed`, `invalid` + `recovered`), and work-token ordering/overlap
  diagnostics.
- Embedded-language dispatch (rule or path selector, first match wins),
  delegation with `max_depth` and cycle detection (`embedded-depth-limit`),
  missing-language diagnostics (`embedded-language-missing`), and `language`
  tagging of nested tokens.
- Line/column calculation with UTF-32 columns over `\n` line starts and
  canonical JSON serialization byte-identical to
  `semalume_rs::TokenStream::canonical_json`.

## Accepted subset

The subset covers every construct used by the checked-in acceptance fixtures
and by the sealed language artifacts in the workspace corpus
(`build/artifacts/languages`). The differential suite verifies byte-for-byte
agreement with the `semalume-rs` interpreter on a representative corpus sample
by default (`SEMALUME_DIFFERENTIAL_ALL=1` for the full sweep).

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
  `LazyRepetition` (minimal-first sequence-expansion semantics), `Named`,
  `Entity`, `Lookahead` (`positive` true/false).
- `Lookbehind` — both `Literal { count, pattern }` (fixed byte window) and
  `Regex { source }` (end-anchored pattern searched in the preceding text),
  positive and negative. The regex source uses the same fixed-width `Re`
  subset; errors are reported as `Unsupported { construct: "Lookbehind", .. }`.
- `WordBoundary` — PARG `\b` / `\B` zero-width predicate using the documented
  `\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}` word set.
- `Capture`, `Scope`, `Ignore`, `Trivia`, `Cut`.
- Runtime state atoms: `StateSet` (literal or expression form), `StatePush`
  (literal or expression), `StatePop`, `StatePeek`, `StateShift`, `StateInc`,
  `StateDec`, `StateCount`, `StateCopy`, `StateEq`, `StateMatch`,
  `StateMatchAscii`, and `StateSwitch` (arm/default targets resolved at
  generation time from `arm_targets`/`default_target` or the `Named` rule
  index).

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

Atoms outside the subset (`Constant`, `TriviaCapture`, `Dynamic`, `Custom`,
`CustomRef`, or unknown variants), unknown entry/grammar fields, general `Re`
syntax, unknown binding kinds, or an unsupported `schema_version`/`shape` are
reported as `Unsupported { construct, detail }` by the generator.

### Runtime fallback contract

On a strict parse failure the compiled runtime returns
`Error::Unsupported { construct: "parse-recovery", .. }` instead of emitting
approximate tokens; callers fall back to the interpreter for that input.
Parser recursion/scope-limit aborts return `construct: "recursion-limit"`;
unknown entries/languages return `construct: "unknown-entry"` /
`"unknown-language"`. Accepted parses always produce total-coverage token
streams (gaps, overlaps, diagnostics included). Plan envelope failures
(checksum, schema/format version, missing language/entry, malformed atoms)
return an explicit parse/validation error rather than partially executing.

## Tests and fixtures

- `tests/generate.rs` — deterministic canonical output, language-order
  independence, embedded closure resolution, provenance/checksum checks,
  snapshot of the checked-in generated plan
  (`tests/fixtures/generated/json.plan.json`), Lookbehind fixture support,
  preprocess/tables/entry-bindings acceptance, and explicit `Unsupported` /
  `InvalidArtifact` diagnostics.
- `tests/compile_and_run.rs` — plan canonical/provenance validation across
  fixtures, embedded closure links, depth limit/binding order preservation, and
  `LazyRepetition` + `Trivia` plan generation.
- `differential-tests/` (excluded workspace member, depends on
  `semalume = { path = "../../semalume-rs" }`) — live byte-identical
  differential tests executing plans on the shared `semalume-rs` runtime:
  - `tests/differential.rs`: fixture corpora, synthetic binding precedence,
    missing-embedded, depth-limit, Lookbehind fixture, and explicit
    unsupported-construct contract.
  - `tests/corpus_differential.rs`:
    - `byte_identical_generated_vs_interpreter_across_artifact_corpus` sweeps
      sealed language artifacts from `SEMALUME_ARTIFACTS_DIR` or the sibling
      `../build/artifacts/languages` directory. Missing artifacts skip
      gracefully (CI without the sibling repo stays green). By default it runs
      a deterministic representative sample; set
      `SEMALUME_DIFFERENTIAL_LANGUAGES=a,b` for an explicit list or
      `SEMALUME_DIFFERENTIAL_ALL=1` for the full corpus sweep.
    - `synthetic_constructs_match_interpreter` builds small sealed artifacts
      in-memory covering every state atom (including state rollback across
      failed alternatives), Lookbehind Literal/Regex, Capture/Scope, Ignore/
      Cut, WordBoundary, Unicode property classes and Unicode case folding.

  Run:

  ```sh
  cargo test --manifest-path differential-tests/Cargo.toml
  SEMALUME_ARTIFACTS_DIR=/path/to/artifacts cargo test \
    --manifest-path differential-tests/Cargo.toml --test corpus_differential
  ```

- `benches/tokenize.rs` — std-only plan-generation benchmark (cold generation
  and steady-state generation). Run `cargo bench --bench tokenize`.
- `differential-tests/benches/tokenize.rs` — interpreter vs compiled-plan cold
  start and steady-state comparison; gates on byte-identical output and asserts
  the compiled matcher is faster than the interpreter in steady state. Run
  `cargo bench --manifest-path differential-tests/Cargo.toml --bench tokenize`.

Regenerate the checked-in sample after generator changes:

```sh
cargo run -- generate \
  --grammar tests/fixtures/languages/json/json.parg.json \
  --classification tests/fixtures/languages/json/json.smls.json \
  --output tests/fixtures/generated/json.plan.json
```

CI (`.github/workflows/ci.yml`) runs `cargo fmt --check`, `cargo clippy
--all-targets --all-features -- -D warnings`, `cargo test`, generates an
`http` sample plan via the CLI twice and checks determinism plus canonical plan
fields with Python, and runs the plan-generation benchmark smoke test.

## Accepted subset by release

- **0.1.0** — acceptance fixtures only: `Str`, single-character `Re` classes
  and ASCII `(?i:...)` literals, `Sequence`, `Alternative`, `Repetition`,
  `Named`, `Entity`, `Lookahead`; empty PARG `preprocess`/`tables`.
- **Unreleased (issue #5, current)** — full corpus subset: regex HIR decoding
  (`\p{...}` Unicode properties, shorthand classes, Unicode case folding,
  fixed class sequences), `Lookbehind` (`Literal` + `Regex`), `WordBoundary`,
  `Capture`/`Scope`/`Ignore`/`Cut`, all runtime state atoms including
  `StateSwitch`/`StateSet` expression forms and `StateMatchAscii`, state-aware
  memoization and rollback scopes, arena-based parse tree, preprocess/tables/
  entry-binding tolerance, corpus differential test runner, and synthetic
  construct tests.
- **Unreleased (issue #9, current)** — data-only canonical
  `semalume.compiled-plan` JSON output shared by embedded and bundle/cache
  runtime paths; `LazyRepetition` and `Trivia` atoms added to the subset.

## Roadmap / current limits

- Parser recovery (resync, partial captures, journaled recovery spans) is
  outside the compiled subset and returns explicit `parse-recovery`
  `Unsupported` errors for interpreter fallback; non-empty entry `resync`
  grammars are rejected at generation time.
- General regex atoms with repetition/alternation/anchors/look-around are not
  compiled; `Re` patterns must decode to a fixed sequence of character
  classes.
- `Constant`, `TriviaCapture`, `Dynamic`, `Custom`/`CustomRef` atoms are
  rejected with explicit `Unsupported` diagnostics. PARG `preprocess`/`tables`
  are accepted for artifact compatibility but their binding pipeline
  (`parse_and_bind`) is not compiled (the tokenizer does not use them).
- Plans are data only; runtime execution, embedding, bundle/cache loading, and
  fallback policy live in `semalume-rs`. Profiling-driven plan specialization
  remains future research.
