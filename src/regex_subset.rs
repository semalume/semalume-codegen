//! Compiler for the `Re` atom subset accepted by the generated runtime.
//!
//! The PARG artifacts emit `Re` atoms for fixed-width patterns: single
//! character classes (`[...]`, including ranges, escapes and Unicode
//! properties such as `\p{L}`) and fixed case-insensitive literals
//! (`(?i:literal)`). Those patterns are decoded here with `regex-syntax` — the
//! same HIR the `regex` crate runs at parse time — into fixed sequences of
//! Unicode scalar classes. The generated runtime carries only the resulting
//! ranges, so it needs no regex engine and no Unicode tables at runtime.
//!
//! A single-character alternation (every branch is one class or one literal
//! character, e.g. `(?:[\p{L}]|[\p{N}]|_)`) is folded into the union character
//! class. Anything whose HIR is not a fixed sequence of character classes
//! (repetition, multi-character alternation branches, anchors/look-around) is
//! rejected with an explicit reason; the generator never guesses at regex
//! semantics.

use regex_syntax::hir::{Class, Hir, HirKind};
use regex_syntax::ParserBuilder;

/// A compiled `Re` atom: either one character class or a fixed sequence of
/// character classes (one Unicode scalar value matched per element).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledRe {
    /// A single Unicode scalar value class, encoded as sorted inclusive
    /// ranges of code points.
    CharClass(Vec<(u32, u32)>),
    /// A fixed sequence of single-character classes. Empty sequences match
    /// the empty string.
    CharSeq(Vec<Vec<(u32, u32)>>),
}

impl CompiledRe {
    /// The classes of the compiled pattern in match order. A single-class
    /// pattern yields one entry.
    pub fn units(&self) -> Vec<&[(u32, u32)]> {
        match self {
            CompiledRe::CharClass(ranges) => vec![ranges.as_slice()],
            CompiledRe::CharSeq(units) => units.iter().map(Vec::as_slice).collect(),
        }
    }
}

pub fn compile_re(pattern: &str) -> Result<CompiledRe, String> {
    let mut parser = ParserBuilder::new().build();
    let hir = parser.parse(pattern).map_err(|error| {
        format!("regex pattern {pattern:?} is outside the generated subset: {error}")
    })?;
    let mut units: Vec<Vec<(u32, u32)>> = Vec::new();
    collect_units(&hir, pattern, &mut units)?;
    if units.len() == 1 {
        Ok(CompiledRe::CharClass(units.pop().expect("one unit")))
    } else {
        Ok(CompiledRe::CharSeq(units))
    }
}

fn collect_units(hir: &Hir, pattern: &str, units: &mut Vec<Vec<(u32, u32)>>) -> Result<(), String> {
    match hir.kind() {
        HirKind::Empty => Ok(()),
        HirKind::Literal(literal) => {
            let text = std::str::from_utf8(&literal.0).map_err(|_| {
                format!("regex pattern {pattern:?} has a non-UTF-8 literal outside the generated subset")
            })?;
            for character in text.chars() {
                let code = character as u32;
                units.push(vec![(code, code)]);
            }
            Ok(())
        }
        HirKind::Class(Class::Unicode(class)) => {
            let ranges: Vec<(u32, u32)> = class
                .iter()
                .map(|range| (range.start() as u32, range.end() as u32))
                .collect();
            units.push(normalize_ranges(&ranges));
            Ok(())
        }
        HirKind::Class(Class::Bytes(_)) => Err(format!(
            "regex pattern {pattern:?} uses a byte class outside the generated subset"
        )),
        HirKind::Capture(capture) => collect_units(&capture.sub, pattern, units),
        HirKind::Concat(items) => {
            for item in items {
                collect_units(item, pattern, units)?;
            }
            Ok(())
        }
        HirKind::Look(_) => Err(format!(
            "regex pattern {pattern:?} uses an anchor or look-around outside the generated subset"
        )),
        HirKind::Alternation(items) => {
            // Accept only alternations where every branch matches exactly one
            // character (single class or single literal): the alternation is
            // then exactly the union class. Multi-unit or empty branches are
            // not fixed single-character sequences and stay rejected (never
            // union sequences positionally, which would accept mixed picks).
            let mut ranges: Vec<(u32, u32)> = Vec::new();
            for item in items {
                let mut branch_units: Vec<Vec<(u32, u32)>> = Vec::new();
                collect_units(item, pattern, &mut branch_units)?;
                if branch_units.len() != 1 {
                    return Err(format!(
                        "regex pattern {pattern:?} is outside the generated subset (alternation branches must each match a single character)"
                    ));
                }
                ranges.extend(branch_units.pop().expect("one unit"));
            }
            units.push(normalize_ranges(&ranges));
            Ok(())
        }
        HirKind::Repetition(_) => Err(format!(
            "regex pattern {pattern:?} is outside the generated subset (only single-character classes and fixed literals are accepted)"
        )),
    }
}

fn normalize_ranges(ranges: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut sorted: Vec<(u32, u32)> = ranges.to_vec();
    sorted.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in sorted {
        match merged.last_mut() {
            Some((_, last_end)) if start <= last_end.saturating_add(1) => {
                if end > *last_end {
                    *last_end = end;
                }
            }
            _ => merged.push((start, end)),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(pattern: &str) -> Vec<(u32, u32)> {
        match compile_re(pattern).unwrap() {
            CompiledRe::CharClass(ranges) => ranges,
            other => panic!("expected a single class, got {other:?}"),
        }
    }

    #[test]
    fn parses_full_range_and_singletons() {
        assert_eq!(class(r"[\x00-\u{10ffff}]"), vec![(0, 0x10FFFF)]);
        assert_eq!(class(r"[\.]"), vec![(b'.' as u32, b'.' as u32)]);
        assert_eq!(class(r"[\-]"), vec![(b'-' as u32, b'-' as u32)]);
        assert_eq!(class(r"[\x5d-\u{10ffff}]"), vec![(0x5d, 0x10FFFF)]);
        assert_eq!(class(r"[a-c]"), vec![(b'a' as u32, b'c' as u32)]);
        assert_eq!(class(r"[\\]"), vec![(b'\\' as u32, b'\\' as u32)]);
    }

    #[test]
    fn negated_class_complements() {
        assert_eq!(class("[^a]"), vec![(0, 96), (98, 0x10FFFF)]);
    }

    #[test]
    fn decodes_unicode_property_classes() {
        let ranges = class(r"[\p{L}]");
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= 'A' as u32 && 'A' as u32 <= end));
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= 'é' as u32 && 'é' as u32 <= end));
        assert!(!ranges
            .iter()
            .any(|&(start, end)| start <= '0' as u32 && '0' as u32 <= end));
        let digits = class(r"[\p{Nd}]");
        assert!(digits
            .iter()
            .any(|&(start, end)| start <= '7' as u32 && '7' as u32 <= end));
        assert!(!digits
            .iter()
            .any(|&(start, end)| start <= 'a' as u32 && 'a' as u32 <= end));
    }

    #[test]
    fn decodes_shorthand_classes() {
        assert!(class(r"\d")
            .iter()
            .any(|&(start, end)| start <= '5' as u32 && '5' as u32 <= end));
        assert!(class(r"\w")
            .iter()
            .any(|&(start, end)| start <= '_' as u32 && '_' as u32 <= end));
        assert!(class(r"\s")
            .iter()
            .any(|&(start, end)| start <= ' ' as u32 && ' ' as u32 <= end));
    }

    #[test]
    fn parses_case_insensitive_literal_sequence() {
        let compiled = compile_re(r"(?i:content\-type)").unwrap();
        let units = compiled.units();
        assert_eq!(units.len(), "content-type".len());
        assert!(units[0]
            .iter()
            .any(|&(s, e)| s <= 'c' as u32 && 'c' as u32 <= e));
        assert!(units[0]
            .iter()
            .any(|&(s, e)| s <= 'C' as u32 && 'C' as u32 <= e));
        // The escaped hyphen is unaffected by case folding.
        let hyphen = units[7];
        assert_eq!(hyphen, &[(b'-' as u32, b'-' as u32)]);
    }

    #[test]
    fn case_insensitive_unicode_expands_simple_folding() {
        let compiled = compile_re("(?i:é)").unwrap();
        let units = compiled.units();
        assert_eq!(units.len(), 1);
        assert!(units[0]
            .iter()
            .any(|&(s, e)| s <= 'é' as u32 && 'é' as u32 <= e));
        assert!(units[0]
            .iter()
            .any(|&(s, e)| s <= 'É' as u32 && 'É' as u32 <= e));
        let kelvin = compile_re("(?i:k)").unwrap();
        let units = kelvin.units();
        assert!(units[0]
            .iter()
            .any(|&(s, e)| s <= '\u{212A}' as u32 && '\u{212A}' as u32 <= e));
    }

    #[test]
    fn decodes_parg_word_boundary_class() {
        let ranges = class(r"[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}]");
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= 'a' as u32 && 'a' as u32 <= end));
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= '9' as u32 && '9' as u32 <= end));
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= '_' as u32 && '_' as u32 <= end));
    }

    #[test]
    fn rejects_general_regex() {
        assert!(compile_re("[a-z]+").is_err());
        assert!(compile_re("ab|cd").is_err());
        assert!(compile_re("^a").is_err());
        assert!(compile_re("a+").is_err());
    }

    #[test]
    fn fixed_width_wildcard_is_a_class() {
        // `.` is a fixed single-character class in the regex HIR; accepting
        // it is exact (matches any character except `\n`).
        let compiled = compile_re(".").unwrap();
        let units = compiled.units();
        assert_eq!(units.len(), 1);
        assert!(units[0]
            .iter()
            .any(|&(s, e)| s <= 'a' as u32 && 'a' as u32 <= e));
        assert!(!units[0]
            .iter()
            .any(|&(s, e)| s <= '\n' as u32 && '\n' as u32 <= e));
    }

    #[test]
    fn single_character_alternations_union_into_one_class() {
        let ranges = class(r"(?:[\p{L}]|[\p{N}]|_)");
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= 'A' as u32 && 'A' as u32 <= end));
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= '7' as u32 && '7' as u32 <= end));
        assert!(ranges
            .iter()
            .any(|&(start, end)| start <= '_' as u32 && '_' as u32 <= end));
        assert!(!ranges
            .iter()
            .any(|&(start, end)| start <= ' ' as u32 && ' ' as u32 <= end));

        let symbols = class(r"(?:=|<|>|~|!|:)");
        for character in ['=', '<', '>', '~', '!', ':'] {
            let code = character as u32;
            assert!(symbols
                .iter()
                .any(|&(start, end)| start <= code && code <= end));
        }
        assert_eq!(
            symbols,
            vec![
                (b'!' as u32, b'!' as u32),
                (b':' as u32, b':' as u32),
                (b'<' as u32, b'>' as u32),
                (b'~' as u32, b'~' as u32),
            ]
        );
    }

    #[test]
    fn nested_alternation_folds_inside_concat() {
        let compiled = compile_re(r"(?:(?:a|b)|c)d").unwrap();
        let units = compiled.units();
        assert_eq!(units.len(), 2);
        for character in ['a', 'b', 'c'] {
            let code = character as u32;
            assert!(units[0]
                .iter()
                .any(|&(start, end)| start <= code && code <= end));
        }
        assert_eq!(units[1], &[(b'd' as u32, b'd' as u32)]);
    }

    #[test]
    fn rejects_multi_character_alternation_branches() {
        assert!(compile_re("(?:ab|cd)").is_err());
        assert!(compile_re("(?:a|bc)").is_err());
        assert!(compile_re("(?:a|)").is_err());
        assert!(compile_re("(?:a|b)+").is_err());
    }
}
