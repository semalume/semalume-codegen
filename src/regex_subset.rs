//! Compiler for the `Re` atom subset accepted by the generated runtime.
//!
//! The accepted PARG artifacts in the bootstrap subset use `Re` atoms for
//! single-character Unicode classes (`[...]`, including ranges and `\x`/`\u`
//! escapes) and for ASCII case-insensitive literals (`(?i:literal)`). Anything
//! else is rejected with an explicit reason; the generator never guesses at
//! regex semantics.

/// A compiled `Re` atom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledRe {
    /// A single Unicode scalar value class, encoded as sorted inclusive
    /// ranges of code points.
    CharClass(Vec<(u32, u32)>),
    /// An ASCII literal matched with ASCII case folding.
    AsciiIgnoreCase(String),
}

pub fn compile_re(pattern: &str) -> Result<CompiledRe, String> {
    if pattern.starts_with("(?i:") {
        return compile_ascii_ignore_case(pattern).map(CompiledRe::AsciiIgnoreCase);
    }
    if pattern.starts_with('[') {
        return parse_char_class(pattern).map(CompiledRe::CharClass);
    }
    Err(format!(
        "regex pattern {pattern:?} is outside the generated subset (only single-character classes and (?i:...) ASCII literals are accepted)"
    ))
}

fn compile_ascii_ignore_case(pattern: &str) -> Result<String, String> {
    let inner = pattern
        .strip_prefix("(?i:")
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or_else(|| format!("malformed case-insensitive literal {pattern:?}"))?;
    let chars: Vec<char> = inner.chars().collect();
    let mut index = 0usize;
    let mut out = String::new();
    while index < chars.len() {
        let character = chars[index];
        index += 1;
        if character == '\\' {
            let value = parse_escape(&chars, &mut index, pattern)?;
            let scalar = char::from_u32(value)
                .ok_or_else(|| format!("invalid escape scalar in {pattern:?}"))?;
            out.push(scalar);
        } else {
            if matches!(
                character,
                '(' | ')' | '[' | ']' | '{' | '}' | '.' | '*' | '+' | '?' | '^' | '$' | '|'
            ) {
                return Err(format!(
                    "regex metacharacter {character:?} inside case-insensitive literal {pattern:?} is outside the generated subset"
                ));
            }
            out.push(character);
        }
    }
    if !out.is_ascii() {
        return Err(format!(
            "non-ASCII case-insensitive literal {pattern:?} is outside the generated subset"
        ));
    }
    Ok(out)
}

fn parse_char_class(pattern: &str) -> Result<Vec<(u32, u32)>, String> {
    let inner = pattern
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or_else(|| format!("malformed character class {pattern:?}"))?;
    let chars: Vec<char> = inner.chars().collect();
    let mut index = 0usize;
    let mut negated = false;
    if chars.first() == Some(&'^') {
        negated = true;
        index = 1;
    }
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    while index < chars.len() {
        let start = parse_class_item(&chars, &mut index, pattern)?;
        let has_range = index + 1 < chars.len() && chars[index] == '-';
        if has_range {
            index += 1;
            let end = parse_class_item(&chars, &mut index, pattern)?;
            if end < start {
                return Err(format!("reversed range in character class {pattern:?}"));
            }
            ranges.push((start, end));
        } else {
            ranges.push((start, start));
        }
    }
    if ranges.is_empty() {
        return Err(format!("empty character class {pattern:?}"));
    }
    let normalized = normalize_ranges(&ranges);
    if negated {
        Ok(complement_ranges(&normalized))
    } else {
        Ok(normalized)
    }
}

fn parse_class_item(chars: &[char], index: &mut usize, pattern: &str) -> Result<u32, String> {
    let character = *chars
        .get(*index)
        .ok_or_else(|| format!("truncated character class {pattern:?}"))?;
    *index += 1;
    if character != '\\' {
        return Ok(character as u32);
    }
    parse_escape(chars, index, pattern)
}

fn parse_escape(chars: &[char], index: &mut usize, pattern: &str) -> Result<u32, String> {
    let escaped = *chars
        .get(*index)
        .ok_or_else(|| format!("dangling escape in {pattern:?}"))?;
    *index += 1;
    match escaped {
        'x' => parse_hex_escape(chars, index, 2, pattern),
        'u' => {
            if chars.get(*index) == Some(&'{') {
                *index += 1;
                parse_braced_hex(chars, index, pattern)
            } else {
                parse_hex_escape(chars, index, 4, pattern)
            }
        }
        'n' => Ok(u32::from('\n')),
        'r' => Ok(u32::from('\r')),
        't' => Ok(u32::from('\t')),
        'f' => Ok(u32::from('\u{0c}')),
        'v' => Ok(u32::from('\u{0b}')),
        'a' => Ok(0x07),
        'e' => Ok(0x1b),
        '0' => Ok(0),
        'p' | 'P' | 'd' | 'D' | 's' | 'S' | 'w' | 'W' | 'b' | 'B' | 'A' | 'z' | 'Z' => Err(
            format!("regex escape \\{escaped} in {pattern:?} is outside the generated subset"),
        ),
        other => Ok(u32::from(other)),
    }
}

fn parse_hex_escape(
    chars: &[char],
    index: &mut usize,
    digits: usize,
    pattern: &str,
) -> Result<u32, String> {
    if chars.get(*index) == Some(&'{') {
        *index += 1;
        return parse_braced_hex(chars, index, pattern);
    }
    let mut value = 0u32;
    for _ in 0..digits {
        let character = *chars
            .get(*index)
            .ok_or_else(|| format!("truncated hex escape in {pattern:?}"))?;
        *index += 1;
        let digit = character
            .to_digit(16)
            .ok_or_else(|| format!("invalid hex digit {character:?} in {pattern:?}"))?;
        value = value
            .checked_mul(16)
            .and_then(|v| v.checked_add(digit))
            .ok_or_else(|| format!("hex escape overflow in {pattern:?}"))?;
    }
    Ok(value)
}

fn parse_braced_hex(chars: &[char], index: &mut usize, pattern: &str) -> Result<u32, String> {
    let mut value = 0u32;
    let mut count = 0usize;
    loop {
        let character = *chars
            .get(*index)
            .ok_or_else(|| format!("unterminated braced hex escape in {pattern:?}"))?;
        *index += 1;
        if character == '}' {
            break;
        }
        let digit = character
            .to_digit(16)
            .ok_or_else(|| format!("invalid hex digit {character:?} in {pattern:?}"))?;
        value = value
            .checked_mul(16)
            .and_then(|v| v.checked_add(digit))
            .ok_or_else(|| format!("hex escape overflow in {pattern:?}"))?;
        count += 1;
    }
    if count == 0 {
        return Err(format!("empty braced hex escape in {pattern:?}"));
    }
    if value > 0x10FFFF {
        return Err(format!("code point out of range in {pattern:?}"));
    }
    Ok(value)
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

fn complement_ranges(ranges: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut cursor = 0u32;
    for &(start, end) in ranges {
        if cursor < start {
            out.push((cursor, start - 1));
        }
        cursor = end.saturating_add(1);
    }
    if cursor <= 0x10FFFF {
        out.push((cursor, 0x10FFFF));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_range_and_singletons() {
        assert_eq!(
            compile_re(r"[\x00-\u{10ffff}]").unwrap(),
            CompiledRe::CharClass(vec![(0, 0x10FFFF)])
        );
        assert_eq!(
            compile_re(r"[\.]").unwrap(),
            CompiledRe::CharClass(vec![(b'.' as u32, b'.' as u32)])
        );
        assert_eq!(
            compile_re(r"[\-]").unwrap(),
            CompiledRe::CharClass(vec![(b'-' as u32, b'-' as u32)])
        );
        assert_eq!(
            compile_re(r"[\x5d-\u{10ffff}]").unwrap(),
            CompiledRe::CharClass(vec![(0x5d, 0x10FFFF)])
        );
        assert_eq!(
            compile_re(r"[a-c]").unwrap(),
            CompiledRe::CharClass(vec![(b'a' as u32, b'c' as u32)])
        );
        assert_eq!(
            compile_re(r"[\\]").unwrap(),
            CompiledRe::CharClass(vec![(b'\\' as u32, b'\\' as u32)])
        );
    }

    #[test]
    fn negated_class_complements() {
        assert_eq!(
            compile_re("[^a]").unwrap(),
            CompiledRe::CharClass(vec![(0, 96), (98, 0x10FFFF)])
        );
    }

    #[test]
    fn parses_ascii_case_insensitive_literal() {
        assert_eq!(
            compile_re(r"(?i:content\-type)").unwrap(),
            CompiledRe::AsciiIgnoreCase("content-type".to_string())
        );
    }

    #[test]
    fn rejects_general_regex() {
        assert!(compile_re("[a-z]+").is_err());
        assert!(compile_re(r"\d").is_err());
        assert!(compile_re("(?i:é)").is_err());
    }
}
