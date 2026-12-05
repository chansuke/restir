//! Block pass: splits the source into [`Line`]s, classifies each line, and
//! dispatches to one function per construct.

use crate::ast::*;
use crate::inline::{is_simple_name, parse_inlines};
use crate::table::{self, TableData};
use crate::width::str_width;

pub(crate) const TAB_WIDTH: usize = 8;

/// Nesting depth (block quotes, list items) after which the remaining lines
/// are kept as one paragraph, so hostile input cannot overflow the stack.
const MAX_DEPTH: usize = 64;

/// One physical line. Offsets are relative to the text being parsed (the
/// whole source, or a directive body).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line<'a> {
    /// The physical line from column 0, without its `\n`. Used to compute
    /// columns; it is never sliced into the tree.
    pub(crate) raw: &'a str,
    /// Byte offset of column 0.
    pub(crate) start: usize,
    /// Indentation in columns, with tabs advancing to the next multiple of 8.
    pub(crate) indent: usize,
    /// Byte offset of `text`.
    pub(crate) content: usize,
    /// Content after the indentation, without trailing whitespace or `\r`.
    pub(crate) text: &'a str,
    pub(crate) blank: bool,
}

impl Line<'_> {
    pub(crate) fn end(&self) -> usize {
        self.content + self.text.len()
    }
}

/// Splits `src` at `\n`, `\r\n`, and a lone `\r`, as docutils splits lines.
fn split_lines(src: &str) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut start = 0;
    loop {
        let end = src[start..]
            .find(['\n', '\r'])
            .map_or(src.len(), |k| start + k);
        let raw = &src[start..end];
        let ws = raw.len() - raw.trim_start_matches([' ', '\t']).len();
        let text = raw[ws..].trim_end();
        lines.push(Line {
            raw,
            start,
            indent: column(raw, ws),
            content: start + ws,
            text,
            blank: text.is_empty(),
        });
        if end == src.len() {
            break;
        }
        start = end + if src[end..].starts_with("\r\n") { 2 } else { 1 };
    }
    lines
}

/// Column of byte `byte` in `raw`.
pub(crate) fn column(raw: &str, byte: usize) -> usize {
    raw[..byte].chars().fold(0, |col, c| {
        if c == '\t' {
            (col / TAB_WIDTH + 1) * TAB_WIDTH
        } else {
            col + 1
        }
    })
}

/// `line` with its first `marker_len` bytes of content (a marker) and the
/// following blanks removed, so the body starts after the marker.
fn after_marker<'a>(line: &Line<'a>, marker_len: usize) -> Line<'a> {
    let text = line.text[marker_len..].trim_start_matches([' ', '\t']);
    let content = line.end() - text.len();
    Line {
        indent: column(line.raw, content - line.start),
        content,
        text,
        blank: text.is_empty(),
        ..*line
    }
}

/// Index after the last non-blank line, starting at `from`, of the block
/// whose lines are blank or indented more than `indent`.
fn indented_end(lines: &[Line<'_>], from: usize, indent: usize) -> usize {
    let mut end = from;
    for (j, line) in lines.iter().enumerate().skip(from) {
        if line.blank {
            continue;
        }
        if line.indent <= indent {
            break;
        }
        end = j + 1;
    }
    end
}

/// Like [`indented_end`], but the block also ends at the first blank line.
fn indented_end_until_blank(lines: &[Line<'_>], from: usize, indent: usize) -> usize {
    (from..lines.len())
        .find(|&j| lines[j].blank || lines[j].indent <= indent)
        .unwrap_or(lines.len())
}

fn skip_blank(lines: &[Line<'_>], from: usize) -> usize {
    (from..lines.len())
        .find(|&j| !lines[j].blank)
        .unwrap_or(lines.len())
}

fn min_indent(lines: &[Line<'_>]) -> usize {
    lines
        .iter()
        .filter(|l| !l.blank)
        .map(|l| l.indent)
        .min()
        .unwrap_or(0)
}

/// The lines of a body that starts after a marker ending at byte `at` of
/// `lines[i].text` and continues on the following lines indented deeper
/// than `lines[i]`, and the index after them. As in docutils, the text on
/// the marker line counts as indented like the lines below it.
fn marker_body<'a>(
    lines: &[Line<'a>],
    i: usize,
    at: usize,
    until_blank: bool,
) -> (Vec<Line<'a>>, usize) {
    let line = lines[i];
    let end = if until_blank {
        indented_end_until_blank(lines, i + 1, line.indent)
    } else {
        indented_end(lines, i + 1, line.indent)
    };
    let mut first = after_marker(&line, at);
    let rest = &lines[i + 1..end];
    if rest.iter().any(|l| !l.blank) {
        first.indent = min_indent(rest);
    }
    let mut body = Vec::with_capacity(end - i);
    body.push(first);
    body.extend_from_slice(rest);
    (body, end)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Enumerator {
    /// The ordinal, or `None` for `#`.
    pub(crate) value: Option<u32>,
    /// Marker length in bytes, including the punctuation.
    pub(crate) len: usize,
    pub(crate) style: EnumStyle,
    pub(crate) delimiter: EnumDelimiter,
}

impl Enumerator {
    /// Whether `next` continues a list whose last item used `self`.
    fn followed_by(self, next: Enumerator) -> bool {
        self.delimiter == next.delimiter
            && match (self.value, next.value) {
                (_, None) => true,
                (Some(a), Some(b)) => self.style == next.style && a.checked_add(1) == Some(b),
                (None, Some(_)) => false,
            }
    }
}

#[derive(Debug, Clone, Copy)]
enum LineKind {
    Blank,
    Indented,
    Bullet(BulletMarker, usize),
    Enumerator(Enumerator),
    Field,
    OptionList,
    Doctest,
    LineBlock,
    GridTable,
    SimpleTable,
    ExplicitMarkup,
    Anonymous,
    Adornment,
    Text,
}

/// Classifies a line in the order docutils tries its patterns.
fn classify(line: &Line<'_>, base: usize, top: bool) -> LineKind {
    let text = line.text;
    if line.blank {
        LineKind::Blank
    } else if line.indent > base {
        LineKind::Indented
    } else if let Some((marker, len)) = bullet_marker(text) {
        LineKind::Bullet(marker, len)
    } else if let Some(e) = enumerator(text, None) {
        LineKind::Enumerator(e)
    } else if field_marker(text).is_some() {
        LineKind::Field
    } else if option_marker(text).is_some() {
        LineKind::OptionList
    } else if starts_marker(text, ">>>") {
        LineKind::Doctest
    } else if starts_marker(text, "|") {
        LineKind::LineBlock
    } else if is_grid_table_top(text) {
        LineKind::GridTable
    } else if is_simple_table_top(text) {
        LineKind::SimpleTable
    } else if starts_marker(text, "..") {
        LineKind::ExplicitMarkup
    } else if starts_marker(text, "__") {
        LineKind::Anonymous
    } else if top && is_adornment(text) {
        LineKind::Adornment
    } else {
        LineKind::Text
    }
}

fn followed_by_blank_or_end(text: &str, at: usize) -> bool {
    matches!(text.as_bytes().get(at), None | Some(b' ' | b'\t'))
}

/// `text` starts with `marker` followed by a blank or the line end.
fn starts_marker(text: &str, marker: &str) -> bool {
    text.starts_with(marker) && followed_by_blank_or_end(text, marker.len())
}

fn bullet_marker(text: &str) -> Option<(BulletMarker, usize)> {
    let c = text.chars().next()?;
    let marker = match c {
        '-' => BulletMarker::Hyphen,
        '*' => BulletMarker::Asterisk,
        '+' => BulletMarker::Plus,
        '\u{2022}' => BulletMarker::Bullet,
        '\u{2023}' => BulletMarker::TriangularBullet,
        '\u{2043}' => BulletMarker::HyphenBullet,
        _ => return None,
    };
    let len = c.len_utf8();
    followed_by_blank_or_end(text, len).then_some((marker, len))
}

/// An enumerator such as `1.`, `a)`, `(iv)`, or `#.`, followed by a blank
/// or the line end. `expected` resolves letters that are both alphabetic
/// and Roman, as the style of the list being continued does in docutils.
pub(crate) fn enumerator(text: &str, expected: Option<EnumStyle>) -> Option<Enumerator> {
    let b = text.as_bytes();
    let open = usize::from(b.first() == Some(&b'('));
    let run = b[open..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || **c == b'#')
        .count();
    if run == 0 {
        return None;
    }
    let delimiter = match (open, b.get(open + run)) {
        (1, Some(b')')) => EnumDelimiter::Parens,
        (0, Some(b')')) => EnumDelimiter::RightParen,
        (0, Some(b'.')) => EnumDelimiter::Period,
        _ => return None,
    };
    let len = open + run + 1;
    if !followed_by_blank_or_end(text, len) {
        return None;
    }
    let seq = &text[open..open + run];
    let (style, value) = if seq == "#" {
        (EnumStyle::Arabic, None)
    } else {
        let style = sequence_style(seq, expected)?;
        (style, Some(ordinal(seq, style)?))
    };
    Some(Enumerator {
        value,
        len,
        style,
        delimiter,
    })
}

fn matches_style(seq: &str, style: EnumStyle) -> bool {
    let b = seq.as_bytes();
    match style {
        EnumStyle::Arabic => b.iter().all(u8::is_ascii_digit),
        EnumStyle::LowerAlpha => b.len() == 1 && b[0].is_ascii_lowercase(),
        EnumStyle::UpperAlpha => b.len() == 1 && b[0].is_ascii_uppercase(),
        EnumStyle::LowerRoman => b.iter().all(|c| b"ivxlcdm".contains(c)),
        EnumStyle::UpperRoman => b.iter().all(|c| b"IVXLCDM".contains(c)),
    }
}

fn sequence_style(seq: &str, expected: Option<EnumStyle>) -> Option<EnumStyle> {
    if let Some(style) = expected.filter(|&s| matches_style(seq, s)) {
        return Some(style);
    }
    match seq {
        "i" => return Some(EnumStyle::LowerRoman),
        "I" => return Some(EnumStyle::UpperRoman),
        _ => {}
    }
    [
        EnumStyle::Arabic,
        EnumStyle::LowerAlpha,
        EnumStyle::UpperAlpha,
        EnumStyle::LowerRoman,
        EnumStyle::UpperRoman,
    ]
    .into_iter()
    .find(|&s| matches_style(seq, s))
}

fn ordinal(seq: &str, style: EnumStyle) -> Option<u32> {
    match style {
        EnumStyle::Arabic => seq.parse().ok(),
        EnumStyle::LowerAlpha => Some(u32::from(seq.as_bytes()[0] - b'a') + 1),
        EnumStyle::UpperAlpha => Some(u32::from(seq.as_bytes()[0] - b'A') + 1),
        EnumStyle::LowerRoman | EnumStyle::UpperRoman => roman_value(seq),
    }
}

/// Value of a Roman numeral in canonical form, from 1 to 4999: up to four
/// `M`, then one digit each for hundreds, tens, and ones. Non-canonical
/// forms such as `IIII` or `VX` are rejected.
fn roman_value(seq: &str) -> Option<u32> {
    let b = seq.as_bytes();
    let mut i = 0;
    let mut value = 0;
    while i < 4 && b.get(i).is_some_and(|c| c.eq_ignore_ascii_case(&b'M')) {
        value += 1000;
        i += 1;
    }
    for (one, five, ten, unit) in [
        (b'C', b'D', b'M', 100),
        (b'X', b'L', b'C', 10),
        (b'I', b'V', b'X', 1),
    ] {
        let (digit, used) = roman_digit(&b[i..], one, five, ten);
        value += digit * unit;
        i += used;
    }
    (i == b.len() && value > 0).then_some(value)
}

/// One canonical Roman digit (0 to 9) at the start of `b`, written with
/// `one`, `five`, and `ten`, and the bytes it takes.
fn roman_digit(b: &[u8], one: u8, five: u8, ten: u8) -> (u32, usize) {
    let at = |k: usize| b.get(k).map(u8::to_ascii_uppercase);
    if at(0) == Some(one) && at(1) == Some(ten) {
        return (9, 2);
    }
    if at(0) == Some(one) && at(1) == Some(five) {
        return (4, 2);
    }
    let (mut digit, mut used) = if at(0) == Some(five) { (5, 1) } else { (0, 0) };
    while used < 4 && at(used) == Some(one) && digit % 5 < 3 {
        digit += 1;
        used += 1;
    }
    (digit, used)
}

/// `:name: ` at the start of `text`: returns the byte index of the closing
/// colon and of the text after it. Follows the docutils `field_marker`
/// pattern: the name does not start with a space or colon or end with a
/// space, and a colon inside it is escaped or not followed by a space,
/// backquote, or the line end.
fn field_marker(text: &str) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    if b.first() != Some(&b':') || matches!(b.get(1), None | Some(b':' | b' ')) {
        return None;
    }
    let mut i = 1;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                let next = text[i + 1..].chars().next()?;
                i += 1 + next.len_utf8();
            }
            b':' if matches!(b.get(i + 1), None | Some(b' ' | b'`')) => {
                let ok = b[i - 1] != b' ' && b.get(i + 1) != Some(&b'`');
                return ok.then(|| (i, i + 1));
            }
            _ => i += 1,
        }
    }
    None
}

/// One option of an option list marker, as byte ranges into the line text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OptionSpan {
    name: (usize, usize),
    argument: Option<(usize, usize)>,
}

impl OptionSpan {
    fn end(&self) -> usize {
        self.argument.map_or(self.name.1, |a| a.1)
    }
}

/// Parses an option list marker such as `-a, --all  ` at the start of
/// `text`. Returns the options and the byte index of the description.
fn option_marker(text: &str) -> Option<(Vec<OptionSpan>, usize)> {
    options_at(text.as_bytes(), 0)
}

fn options_at(b: &[u8], pos: usize) -> Option<(Vec<OptionSpan>, usize)> {
    for opt in option_candidates(b, pos) {
        let after = opt.end();
        if b[after..].starts_with(b", ") {
            if let Some((mut rest, end)) = options_at(b, after + 2) {
                rest.insert(0, opt);
                return Some((rest, end));
            }
        }
        if after == b.len() || (b[after] == b' ' && after + 1 == b.len()) {
            return Some((vec![opt], b.len()));
        }
        if b[after..].starts_with(b"  ") {
            let spaces = b[after..].iter().take_while(|&&c| c == b' ').count();
            return Some((vec![opt], after + spaces));
        }
    }
    None
}

/// The ways an option can start at `pos`, with an argument first.
fn option_candidates(b: &[u8], pos: usize) -> Vec<OptionSpan> {
    let rest = &b[pos..];
    let name_end =
        if rest.len() >= 2 && matches!(rest[0], b'-' | b'+') && rest[1].is_ascii_alphanumeric() {
            // A short option, `-a`; the argument may follow without a space.
            let end = pos + 2;
            let mut out = Vec::new();
            let arg_at = if b.get(end) == Some(&b' ') {
                end + 1
            } else {
                end
            };
            if let Some(arg_end) = option_argument(b, arg_at) {
                out.push(OptionSpan {
                    name: (pos, end),
                    argument: Some((arg_at, arg_end)),
                });
            }
            if arg_at != end {
                if let Some(arg_end) = option_argument(b, end) {
                    out.push(OptionSpan {
                        name: (pos, end),
                        argument: Some((end, arg_end)),
                    });
                }
            }
            out.push(OptionSpan {
                name: (pos, end),
                argument: None,
            });
            return out;
        } else if rest.starts_with(b"--") || rest.starts_with(b"/") {
            let prefix = if rest[0] == b'/' { 1 } else { 2 };
            let first = pos + prefix;
            if !b.get(first).is_some_and(u8::is_ascii_alphanumeric) {
                return Vec::new();
            }
            first
                + b[first..]
                    .iter()
                    .take_while(|&&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                    .count()
        } else {
            return Vec::new();
        };
    let mut out = Vec::new();
    if matches!(b.get(name_end), Some(b' ' | b'=')) {
        if let Some(arg_end) = option_argument(b, name_end + 1) {
            out.push(OptionSpan {
                name: (pos, name_end),
                argument: Some((name_end + 1, arg_end)),
            });
        }
    }
    out.push(OptionSpan {
        name: (pos, name_end),
        argument: None,
    });
    out
}

/// End of an option argument at `pos`: a letter followed by letters,
/// digits, `_`, or `-`, or text in angle brackets.
fn option_argument(b: &[u8], pos: usize) -> Option<usize> {
    match b.get(pos)? {
        c if c.is_ascii_alphabetic() => Some(
            pos + 1
                + b[pos + 1..]
                    .iter()
                    .take_while(|&&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                    .count(),
        ),
        b'<' => {
            let close = b[pos + 1..].iter().position(|&c| c == b'<' || c == b'>')?;
            (close > 0 && b[pos + 1 + close] == b'>').then_some(pos + close + 2)
        }
        _ => None,
    }
}

/// A line of one repeated ASCII punctuation character.
pub(crate) fn is_adornment(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .first()
        .is_some_and(|&c| c.is_ascii_punctuation() && bytes.iter().all(|&b| b == c))
}

/// `+-...-+` with only `-` and `+` inside: the top of a grid table.
fn is_grid_table_top(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 5
        && b.starts_with(b"+-")
        && b.ends_with(b"-+")
        && b.iter().all(|&c| c == b'-' || c == b'+')
}

/// Two or more runs of `=` separated by spaces: the top of a simple table.
fn is_simple_table_top(text: &str) -> bool {
    text.split(' ').filter(|run| !run.is_empty()).count() >= 2
        && text.bytes().all(|c| c == b'=' || c == b' ')
}

fn option_marker_end(text: &str) -> Option<usize> {
    if !text.starts_with(':') {
        return None;
    }
    let q = text[1..].find(':').map(|q| q + 1)?;
    let name = &text[1..q];
    let valid = !name.is_empty()
        && !name.starts_with(char::is_whitespace)
        && !name.ends_with(char::is_whitespace)
        && followed_by_blank_or_end(text, q + 1);
    valid.then_some(q)
}

/// Whether `s` ends with a backslash that escapes whatever follows it.
fn ends_with_escape(s: &str) -> bool {
    s.bytes().rev().take_while(|&c| c == b'\\').count() % 2 == 1
}

/// For text after `.. _`, the target name's byte range (`None` for an
/// anonymous target) and the index after the closing colon. Follows the
/// docutils hyperlink target pattern, taking the shortest name.
fn target_name(rest: &str) -> Option<(Option<(usize, usize)>, usize)> {
    let b = rest.as_bytes();
    if b.first() == Some(&b'_') {
        let colon = if b.get(1) == Some(&b' ') { 2 } else { 1 };
        let ok = b.get(colon) == Some(&b':') && followed_by_blank_or_end(rest, colon + 1);
        return ok.then_some((None, colon + 1));
    }
    let quoted = b.first() == Some(&b'`');
    let ns = usize::from(quoted);
    if matches!(b.get(ns), None | Some(b' ' | b'`')) {
        return None;
    }
    for (p, _) in rest.match_indices(':') {
        if p <= ns || !followed_by_blank_or_end(rest, p + 1) {
            continue;
        }
        let spaced = (b[p - 1] == b' ').then(|| p - 1);
        for q in spaced.into_iter().chain([p]) {
            let before = &rest[..q];
            let inner_end = if quoted {
                match before.strip_suffix('`') {
                    Some(inner) if inner.len() > ns => inner.len(),
                    _ => continue,
                }
            } else {
                q
            };
            let inner = &rest[ns..inner_end];
            if inner.is_empty()
                || inner.ends_with(char::is_whitespace)
                || ends_with_escape(inner)
                || (!quoted && inner.ends_with(':') && !ends_with_escape(&inner[..inner.len() - 1]))
            {
                continue;
            }
            return Some((Some((ns, inner_end)), p + 1));
        }
    }
    None
}

/// For text after `.. |`, the end of the substitution name and the index
/// after the closing bar and the blanks that follow it.
fn substitution_name(rest: &str) -> Option<(usize, usize)> {
    for (p, _) in rest.match_indices('|') {
        let name = &rest[..p];
        if name.is_empty()
            || name.ends_with(char::is_whitespace)
            || ends_with_escape(name)
            || !followed_by_blank_or_end(rest, p + 1)
        {
            continue;
        }
        let after = rest[p + 1..].trim_start_matches([' ', '\t']);
        return Some((p, rest.len() - after.len()));
    }
    None
}

/// The block quote attribution marker (`--`, `---`, or an em dash) and the
/// blanks after it, followed by text. Returns the length to skip.
fn attribution_marker(text: &str) -> Option<usize> {
    let dash = if text.starts_with("---") && !text[3..].starts_with('-') {
        3
    } else if text.starts_with("--") && !text[2..].starts_with('-') {
        2
    } else if text.starts_with('\u{2014}') {
        '\u{2014}'.len_utf8()
    } else {
        return None;
    };
    let rest = text[dash..].trim_start_matches(' ');
    (!rest.is_empty()).then_some(text.len() - rest.len())
}

pub(crate) fn parse_document(src: &str) -> Blocks<'_> {
    let lines = split_lines(src);
    let mut parser = Parser::new(src, 0);
    parser.blocks(&lines, 0, true)
}

/// Parses a directive body: `body` is a slice of the source that starts at
/// column 0 of a line at absolute byte `offset`.
pub(crate) fn parse_nested(body: &str, offset: u32) -> Blocks<'_> {
    let lines = split_lines(body);
    let mut parser = Parser::new(body, offset);
    parser.nested(&lines, min_indent(&lines))
}

struct Parser<'a> {
    src: &'a str,
    /// Absolute offset of `src` in the document source.
    offset: u32,
    /// Heading styles in order of first appearance; level = index + 1.
    styles: Vec<HeadingStyle>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, offset: u32) -> Self {
        Parser {
            src,
            offset,
            styles: Vec::new(),
            depth: 0,
        }
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.offset + start as u32, self.offset + end as u32)
    }

    fn spanned<T>(&self, node: T, start: usize, end: usize) -> Spanned<T> {
        Spanned::new(node, self.span(start, end))
    }

    fn slice(&self, start: usize, end: usize) -> Spanned<&'a str> {
        self.spanned(&self.src[start..end], start, end)
    }

    fn inlines(&self, start: usize, end: usize) -> Inlines<'a> {
        parse_inlines(&self.src[start..end], self.offset + start as u32)
    }

    /// Parses blocks whose lines are all at indent `base` or deeper. Only the
    /// document itself is `top`: headings and transitions live there.
    fn blocks(&mut self, lines: &[Line<'a>], base: usize, top: bool) -> Blocks<'a> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            i = match classify(&lines[i], base, top) {
                LineKind::Blank => i + 1,
                LineKind::Indented => self.block_quote(lines, i, base, &mut out),
                LineKind::Bullet(marker, len) => self.bullet_list(lines, i, marker, len, &mut out),
                LineKind::Enumerator(e) => self.enumerated_list(lines, i, e, base, top, &mut out),
                LineKind::Field => self.field_list(lines, i, &mut out),
                LineKind::OptionList => self.option_list(lines, i, base, top, &mut out),
                LineKind::Doctest => self.doctest(lines, i, &mut out),
                LineKind::LineBlock => self.line_block(lines, i, &mut out),
                LineKind::GridTable => self.table(lines, i, base, top, true, &mut out),
                LineKind::SimpleTable => self.table(lines, i, base, top, false, &mut out),
                LineKind::ExplicitMarkup => self.explicit_markup(lines, i, &mut out),
                LineKind::Anonymous => self.anonymous_target(lines, i, &mut out),
                LineKind::Adornment => self.adornment(lines, i, base, &mut out),
                LineKind::Text => self.paragraph(lines, i, base, top, true, &mut out),
            };
        }
        out
    }

    /// Blocks of a nested container (block quote, list item, directive body).
    fn nested(&mut self, lines: &[Line<'a>], base: usize) -> Blocks<'a> {
        if self.depth >= MAX_DEPTH {
            return self.flat_paragraph(lines);
        }
        self.depth += 1;
        let blocks = self.blocks(lines, base, false);
        self.depth -= 1;
        blocks
    }

    /// Parses the lines of a marker body as nested blocks.
    fn body(&mut self, lines: &[Line<'a>]) -> Blocks<'a> {
        self.nested(lines, min_indent(lines))
    }

    fn flat_paragraph(&self, lines: &[Line<'a>]) -> Blocks<'a> {
        let mut non_blank = lines.iter().filter(|l| !l.blank);
        let Some(first) = non_blank.next() else {
            return Vec::new();
        };
        let end = non_blank.next_back().unwrap_or(first).end();
        let inlines = self.inlines(first.content, end);
        vec![self.spanned(Block::Paragraph(inlines), first.content, end)]
    }

    fn heading(
        &mut self,
        adornment: u8,
        overline: bool,
        title: &Line<'a>,
        start: usize,
        end: usize,
    ) -> Spanned<Block<'a>> {
        let style = HeadingStyle {
            adornment: char::from(adornment),
            overline,
        };
        let index = match self.styles.iter().position(|s| *s == style) {
            Some(index) => index,
            None => {
                self.styles.push(style);
                self.styles.len() - 1
            }
        };
        let level = u8::try_from(index + 1).unwrap_or(u8::MAX);
        let title = self.inlines(title.content, title.end());
        self.spanned(
            Block::Heading {
                level,
                style,
                title,
            },
            start,
            end,
        )
    }

    /// A text block. At top level its first two lines may be an underlined
    /// title. A first line followed by an indented line is a definition
    /// list term. A trailing `::` introduces a literal block.
    fn paragraph(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        base: usize,
        top: bool,
        allow_title: bool,
        out: &mut Blocks<'a>,
    ) -> usize {
        let first = lines[i];
        if let Some(next) = lines.get(i + 1) {
            // As in docutils, an underline shorter than the title still
            // counts when it is at least four characters long.
            if top
                && allow_title
                && first.indent == 0
                && !next.blank
                && next.indent == 0
                && is_adornment(next.text)
                && (next.text.len() >= str_width(first.text) || next.text.len() >= 4)
            {
                let heading = self.heading(
                    next.text.as_bytes()[0],
                    false,
                    &first,
                    first.content,
                    next.end(),
                );
                out.push(heading);
                return i + 2;
            }
            if !next.blank && next.indent > first.indent {
                return self.definition_list(lines, i, base, top, out);
            }
        }

        let mut j = i + 1;
        while j < lines.len() && !lines[j].blank && lines[j].indent <= base {
            j += 1;
        }
        let start = first.content;
        let end = lines[j - 1].end();
        let text = &self.src[start..end];
        let Some(before) = text.strip_suffix("::") else {
            out.push(self.spanned(Block::Paragraph(self.inlines(start, end)), start, end));
            return j;
        };

        let inline_end = if before.is_empty() {
            None
        } else if before.ends_with(char::is_whitespace) {
            Some(start + before.trim_end().len())
        } else {
            Some(end - 1)
        };
        if let Some(inline_end) = inline_end {
            let inlines = self.inlines(start, inline_end);
            out.push(self.spanned(Block::Paragraph(inlines), start, end));
        }
        self.literal_block(lines, j, base, out)
    }

    /// The literal block after a paragraph that ends with `::`, starting
    /// at line `j`: indented lines, or unindented lines that all start with
    /// the same punctuation character.
    fn literal_block(
        &mut self,
        lines: &[Line<'a>],
        j: usize,
        base: usize,
        out: &mut Blocks<'a>,
    ) -> usize {
        let k = skip_blank(lines, j);
        let Some(first) = lines.get(k) else {
            return j;
        };
        let end = if first.indent > base {
            indented_end(lines, j, base)
        } else {
            let quote = first.text.as_bytes()[0];
            if k == j || !quote.is_ascii_punctuation() {
                return j;
            }
            (k..lines.len())
                .find(|&m| {
                    let l = &lines[m];
                    l.blank || l.indent != base || l.text.as_bytes()[0] != quote
                })
                .unwrap_or(lines.len())
        };
        let literal = self.slice(first.start, lines[end - 1].end());
        out.push(Spanned::new(
            Block::LiteralBlock(literal.node),
            literal.span,
        ));
        end
    }

    /// An adornment line at top level: overline title, transition, or text.
    fn adornment(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        base: usize,
        out: &mut Blocks<'a>,
    ) -> usize {
        let over = lines[i];
        let ch = over.text.as_bytes()[0];
        if let (Some(title), Some(under)) = (lines.get(i + 1), lines.get(i + 2)) {
            if !title.blank
                && !under.blank
                && under.indent == 0
                && is_adornment(under.text)
                && under.text.as_bytes()[0] == ch
            {
                let heading = self.heading(ch, true, title, over.content, under.end());
                out.push(heading);
                return i + 3;
            }
        }
        let blank_before = i == 0 || lines[i - 1].blank;
        let blank_after = lines.get(i + 1).is_none_or(|l| l.blank);
        if blank_before && blank_after && over.text.len() >= 4 {
            out.push(self.spanned(Block::Transition, over.content, over.end()));
            return i + 1;
        }
        self.paragraph(lines, i, base, true, false, out)
    }

    /// Indented lines. A line after a blank line that starts with `--`,
    /// `---`, or an em dash, at the quote's indent, is an attribution that
    /// ends the quote; lines after it start another quote.
    fn block_quote(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        base: usize,
        out: &mut Blocks<'a>,
    ) -> usize {
        let end = indented_end(lines, i, base);
        let mut start = i;
        while start < end {
            let quote = &lines[start..end];
            let indent = min_indent(quote);
            let Some((at, skip, attr_end)) = Self::find_attribution(quote, indent) else {
                let blocks = self.nested(quote, indent);
                out.push(self.spanned(
                    Block::BlockQuote(blocks),
                    quote[0].content,
                    lines[end - 1].end(),
                ));
                break;
            };
            let mut blocks = self.nested(&quote[..at], indent);
            let dash = quote[at];
            let last = quote[attr_end - 1];
            let attribution = self.inlines(dash.content + skip, last.end());
            blocks.push(self.spanned(Block::Attribution(attribution), dash.content, last.end()));
            out.push(self.spanned(Block::BlockQuote(blocks), quote[0].content, last.end()));
            start = skip_blank(lines, start + attr_end);
        }
        end
    }

    /// Finds an attribution in `quote`: its line index, the length of its
    /// marker, and the index after its last line.
    fn find_attribution(quote: &[Line<'_>], indent: usize) -> Option<(usize, usize, usize)> {
        let mut seen_text = false;
        for (k, line) in quote.iter().enumerate() {
            if line.blank {
                continue;
            }
            if seen_text && quote[k - 1].blank && line.indent == indent {
                if let Some(skip) = attribution_marker(line.text) {
                    let end = (k + 1..quote.len())
                        .find(|&m| quote[m].blank)
                        .unwrap_or(quote.len());
                    let rest = &quote[k + 1..end];
                    if rest.iter().all(|l| l.indent == rest[0].indent) {
                        return Some((k, skip, end));
                    }
                }
            }
            seen_text = true;
        }
        None
    }

    /// One list item whose marker (`marker_len` bytes) starts line `i`.
    /// Returns the item and the index after its last non-blank line.
    fn list_item(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        marker_len: usize,
    ) -> (Spanned<ListItem<'a>>, usize) {
        let marker_line = lines[i];
        let first = after_marker(&marker_line, marker_len);
        // Like docutils, the body is indented to the first line's text
        // column; an empty first line defers to the continuation lines.
        let body_floor = if first.blank {
            marker_line.indent
        } else {
            first.indent - 1
        };
        let end = indented_end(lines, i + 1, body_floor);
        let mut item_lines = Vec::with_capacity(end - i);
        item_lines.push(first);
        item_lines.extend_from_slice(&lines[i + 1..end]);
        let blocks = self.body(&item_lines);
        let item = self.spanned(
            ListItem { blocks },
            marker_line.content,
            lines[end - 1].end(),
        );
        (item, end)
    }

    fn bullet_list(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        marker: BulletMarker,
        len: usize,
        out: &mut Blocks<'a>,
    ) -> usize {
        let indent = lines[i].indent;
        let mut items = Vec::new();
        let mut j = i;
        loop {
            let (item, next) = self.list_item(lines, j, len);
            items.push(item);
            let k = skip_blank(lines, next);
            match lines.get(k) {
                Some(l)
                    if l.indent == indent
                        && bullet_marker(l.text).is_some_and(|(m, _)| m == marker) =>
                {
                    j = k
                }
                _ => {
                    j = next;
                    break;
                }
            }
        }
        let end = lines[j - 1].end();
        out.push(self.spanned(Block::BulletList { marker, items }, lines[i].content, end));
        j
    }

    /// An enumerator line `e` starts an item only if the next line is blank,
    /// indented, a successor enumerator at the same indent, or absent; this
    /// keeps `2026. was a year` inside a paragraph.
    fn item_start_ok(lines: &[Line<'_>], i: usize, e: Enumerator) -> bool {
        match lines.get(i + 1) {
            None => true,
            Some(next) => {
                next.blank
                    || next.indent > lines[i].indent
                    || (next.indent == lines[i].indent
                        && enumerator(next.text, Some(e.style)).is_some_and(|n| e.followed_by(n)))
            }
        }
    }

    fn enumerated_list(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        first: Enumerator,
        base: usize,
        top: bool,
        out: &mut Blocks<'a>,
    ) -> usize {
        if !Self::item_start_ok(lines, i, first) {
            return self.paragraph(lines, i, base, top, true, out);
        }
        let indent = lines[i].indent;
        let mut items = Vec::new();
        let mut current = first;
        let mut j = i;
        loop {
            let (item, next) = self.list_item(lines, j, current.len);
            items.push(item);
            let k = skip_blank(lines, next);
            let following = lines
                .get(k)
                .filter(|l| l.indent == indent)
                .and_then(|l| enumerator(l.text, Some(first.style)))
                .filter(|&e| current.followed_by(e) && Self::item_start_ok(lines, k, e));
            match following {
                Some(e) => {
                    current = e;
                    j = k;
                }
                None => {
                    j = next;
                    break;
                }
            }
        }
        let end = lines[j - 1].end();
        let list = Block::EnumeratedList {
            start: first.value,
            items,
            style: first.style,
            delimiter: first.delimiter,
        };
        out.push(self.spanned(list, lines[i].content, end));
        j
    }

    /// Whether line `k` starts another definition list item: plain text
    /// followed directly by a deeper line.
    fn is_term(lines: &[Line<'_>], k: usize, base: usize, top: bool) -> bool {
        matches!(classify(&lines[k], base, top), LineKind::Text)
            && lines
                .get(k + 1)
                .is_some_and(|n| !n.blank && n.indent > lines[k].indent)
    }

    fn definition_list(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        base: usize,
        top: bool,
        out: &mut Blocks<'a>,
    ) -> usize {
        let indent = lines[i].indent;
        let mut items = Vec::new();
        let mut j = i;
        loop {
            let term_line = lines[j];
            let end = indented_end(lines, j + 1, term_line.indent);
            let definition = self.body(&lines[j + 1..end]);
            let (term, classifiers) = self.term(&term_line);
            let item = DefinitionItem {
                term,
                classifiers,
                definition,
            };
            items.push(self.spanned(item, term_line.content, lines[end - 1].end()));
            let k = skip_blank(lines, end);
            if k < lines.len() && lines[k].indent == indent && Self::is_term(lines, k, base, top) {
                j = k;
            } else {
                j = end;
                break;
            }
        }
        let end = lines[j - 1].end();
        out.push(self.spanned(Block::DefinitionList(items), lines[i].content, end));
        j
    }

    /// Splits a term line at ` : ` in its text into the term and its
    /// classifiers. Inline markup after a classifier belongs to it.
    fn term(&self, line: &Line<'a>) -> (Inlines<'a>, Vec<Spanned<Inlines<'a>>>) {
        let mut term = Vec::new();
        let mut classifiers: Vec<Inlines<'a>> = Vec::new();
        for node in self.inlines(line.content, line.end()) {
            let Inline::Text(text) = node.node else {
                classifiers.last_mut().unwrap_or(&mut term).push(node);
                continue;
            };
            let base = node.span.start;
            let mut parts = classifier_parts(text).into_iter().peekable();
            let mut first = true;
            while let Some((s, e)) = parts.next() {
                if !first {
                    classifiers.push(Vec::new());
                }
                first = false;
                let piece = &text[s..e];
                let piece = if parts.peek().is_some() {
                    piece.trim_end()
                } else {
                    piece
                };
                if !piece.is_empty() {
                    let span = Span::new(base + s as u32, base + (s + piece.len()) as u32);
                    let target = classifiers.last_mut().unwrap_or(&mut term);
                    target.push(Spanned::new(Inline::Text(piece), span));
                }
            }
        }
        let classifiers = classifiers
            .into_iter()
            .filter(|c| !c.is_empty())
            .map(|c| {
                let span = Span::new(c[0].span.start, c[c.len() - 1].span.end);
                Spanned::new(c, span)
            })
            .collect();
        (term, classifiers)
    }

    fn field_list(&mut self, lines: &[Line<'a>], i: usize, out: &mut Blocks<'a>) -> usize {
        let indent = lines[i].indent;
        let mut fields = Vec::new();
        let mut j = i;
        loop {
            let line = lines[j];
            let Some((colon, at)) = field_marker(line.text) else {
                break;
            };
            let name = self.inlines(line.content + 1, line.content + colon);
            let (body_lines, end) = marker_body(lines, j, at, false);
            let body = self.body(&body_lines);
            fields.push(self.spanned(Field { name, body }, line.content, lines[end - 1].end()));
            let k = skip_blank(lines, end);
            j = end;
            match lines.get(k) {
                Some(l) if l.indent == indent && field_marker(l.text).is_some() => j = k,
                _ => break,
            }
        }
        let end = lines[j - 1].end();
        out.push(self.spanned(Block::FieldList(fields), lines[i].content, end));
        j
    }

    /// The description of an option list item at line `i`, or `None` when
    /// the marker has no description and the line is text.
    fn option_item(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
    ) -> Option<(Spanned<OptionItem<'a>>, usize)> {
        let line = lines[i];
        let (spans, at) = option_marker(line.text)?;
        let (body_lines, end) = marker_body(lines, i, at, false);
        if body_lines.iter().all(|l| l.blank) {
            return None;
        }
        let options = spans
            .iter()
            .map(|o| {
                let c = line.content;
                let option = CommandOption {
                    name: self.slice(c + o.name.0, c + o.name.1),
                    argument: o.argument.map(|(s, e)| self.slice(c + s, c + e)),
                };
                self.spanned(option, c + o.name.0, c + o.end())
            })
            .collect();
        let description = self.body(&body_lines);
        let item = OptionItem {
            options,
            description,
        };
        Some((self.spanned(item, line.content, lines[end - 1].end()), end))
    }

    fn option_list(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        base: usize,
        top: bool,
        out: &mut Blocks<'a>,
    ) -> usize {
        let Some((first, mut j)) = self.option_item(lines, i) else {
            return self.paragraph(lines, i, base, top, true, out);
        };
        let indent = lines[i].indent;
        let mut items = vec![first];
        loop {
            let k = skip_blank(lines, j);
            if k >= lines.len() || lines[k].indent != indent {
                break;
            }
            match self.option_item(lines, k) {
                Some((item, end)) => {
                    items.push(item);
                    j = end;
                }
                None => break,
            }
        }
        let end = lines[j - 1].end();
        out.push(self.spanned(Block::OptionList(items), lines[i].content, end));
        j
    }

    /// `>>>` and the lines after it up to a blank line.
    fn doctest(&mut self, lines: &[Line<'a>], i: usize, out: &mut Blocks<'a>) -> usize {
        let j = (i + 1..lines.len())
            .find(|&j| lines[j].blank)
            .unwrap_or(lines.len());
        let text = self.slice(lines[i].content, lines[j - 1].end());
        out.push(Spanned::new(Block::DoctestBlock(text.node), text.span));
        j
    }

    /// Consecutive `|` lines at one indent. A line's text continues on the
    /// deeper lines below it.
    fn line_block(&mut self, lines: &[Line<'a>], i: usize, out: &mut Blocks<'a>) -> usize {
        let indent = lines[i].indent;
        let mut items = Vec::new();
        let mut prev_indent = 0;
        let mut j = i;
        while j < lines.len()
            && !lines[j].blank
            && lines[j].indent == indent
            && starts_marker(lines[j].text, "|")
        {
            let line = lines[j];
            let after = &line.text[1..];
            let spaces = after.len() - after.trim_start_matches(' ').len();
            let next = indented_end_until_blank(lines, j + 1, line.indent);
            let content_start = line.content + 1 + spaces;
            let end = lines[next - 1].end().max(line.end());
            let line_indent = if line.text.len() > 1 {
                u32::try_from(spaces.saturating_sub(1)).unwrap_or(u32::MAX)
            } else {
                prev_indent
            };
            prev_indent = line_indent;
            let content = if content_start < end {
                self.inlines(content_start, end)
            } else {
                Vec::new()
            };
            let item = LineBlockLine {
                indent: line_indent,
                content,
            };
            items.push(self.spanned(item, line.content, end));
            j = next;
        }
        let end = lines[j - 1].end();
        out.push(self.spanned(Block::LineBlock(items), lines[i].content, end));
        j
    }

    fn table(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        base: usize,
        top: bool,
        grid: bool,
        out: &mut Blocks<'a>,
    ) -> usize {
        let parsed = if grid {
            table::grid(lines, i)
        } else {
            table::simple(lines, i)
        };
        let Some((data, end)) = parsed else {
            return self.paragraph(lines, i, base, top, true, out);
        };
        let table = self.build_table(data);
        out.push(self.spanned(Block::Table(table), lines[i].content, lines[end - 1].end()));
        end
    }

    fn build_table(&self, data: TableData) -> Table<'a> {
        let mut rows = data.rows.into_iter().map(|row| {
            let cells = row
                .cells
                .into_iter()
                .map(|cell| {
                    let paragraphs = cell
                        .paragraphs
                        .into_iter()
                        .map(|p| {
                            p.into_iter()
                                .map(|(s, e)| self.spanned(self.inlines(s, e), s, e))
                                .collect()
                        })
                        .collect();
                    let node = TableCell {
                        rows: cell.rows,
                        columns: cell.columns,
                        paragraphs,
                    };
                    self.spanned(node, cell.span.0, cell.span.1)
                })
                .collect();
            self.spanned(TableRow { cells }, row.span.0, row.span.1)
        });
        let head = rows.by_ref().take(data.head_rows).collect();
        let body = rows.collect();
        Table {
            widths: data.widths,
            head,
            body,
        }
    }

    /// Footnotes, citations, hyperlink targets, substitution definitions,
    /// directives, and comments, which all start with `..`.
    fn explicit_markup(&mut self, lines: &[Line<'a>], i: usize, out: &mut Blocks<'a>) -> usize {
        let line = lines[i];
        if line.text == ".." && lines.get(i + 1).is_none_or(|l| l.blank) {
            // An empty comment does not swallow the indented block after the
            // blank line.
            let empty = self.slice(line.end(), line.end());
            out.push(self.spanned(Block::Comment(empty.node), line.content, line.end()));
            return i + 1;
        }
        let rest = line.text[2..].trim_start_matches(' ');
        let at = line.text.len() - rest.len();
        let parsed = match rest.as_bytes() {
            [b'_', c, ..] if *c != b' ' => self.hyperlink_target(lines, i, at + 1),
            [b'|', c, ..] if *c != b' ' => self.substitution_definition(lines, i, at + 1),
            [b'[', ..] => self.note(lines, i, at),
            _ => {
                let end = indented_end(lines, i + 1, line.indent);
                self.directive(lines, i, at, end, true)
                    .map(|d| (Block::Directive(d), end))
            }
        };
        let (node, end) = parsed.unwrap_or_else(|| {
            let end = indented_end(lines, i + 1, line.indent);
            (self.comment(lines, i, end), end)
        });
        out.push(self.spanned(node, line.content, lines[end - 1].end()));
        end
    }

    fn comment(&self, lines: &[Line<'a>], i: usize, end: usize) -> Block<'a> {
        let line = lines[i];
        let first = line.text[2..].trim_start();
        let text_start = if !first.is_empty() {
            line.end() - first.len()
        } else {
            lines[i + 1..end]
                .iter()
                .find(|l| !l.blank)
                .map_or(line.end(), |l| l.content)
        };
        Block::Comment(self.slice(text_start, lines[end - 1].end()).node)
    }

    /// `.. [label] text`: a footnote or a citation, with `at` at the `[`.
    fn note(&mut self, lines: &[Line<'a>], i: usize, at: usize) -> Option<(Block<'a>, usize)> {
        let line = lines[i];
        let inner = &line.text[at + 1..];
        let close = inner.find(']')?;
        let label = &inner[..close];
        let after = at + 1 + close + 1;
        if !followed_by_blank_or_end(line.text, after) {
            return None;
        }
        let footnote = (!label.is_empty() && label.bytes().all(|c| c.is_ascii_digit()))
            || label == "#"
            || label == "*"
            || label.strip_prefix('#').is_some_and(is_simple_name);
        if !footnote && !is_simple_name(label) {
            return None;
        }
        let label = self.slice(line.content + at + 1, line.content + at + 1 + close);
        let (body_lines, end) = marker_body(lines, i, after, false);
        let blocks = self.body(&body_lines);
        let node = if footnote {
            Block::Footnote(Footnote { label, blocks })
        } else {
            Block::Citation(Citation { label, blocks })
        };
        Some((node, end))
    }

    /// `.. _name: link`, with `at` after the `_`.
    fn hyperlink_target(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        at: usize,
    ) -> Option<(Block<'a>, usize)> {
        let line = lines[i];
        let (name, after) = target_name(&line.text[at..])?;
        let name = name.map(|(s, e)| self.slice(line.content + at + s, line.content + at + e));
        let (link, end) = self.link_block(lines, i, at + after);
        Some((Block::Target(Target { name, link }), end))
    }

    /// `__ link`: an anonymous target.
    fn anonymous_target(&mut self, lines: &[Line<'a>], i: usize, out: &mut Blocks<'a>) -> usize {
        let (link, end) = self.link_block(lines, i, 2);
        let target = Target { name: None, link };
        out.push(self.spanned(
            Block::Target(target),
            lines[i].content,
            lines[end - 1].end(),
        ));
        end
    }

    /// The link of a target: the text from byte `at` of `lines[i]` and the
    /// deeper lines after it up to a blank line.
    fn link_block(
        &self,
        lines: &[Line<'a>],
        i: usize,
        at: usize,
    ) -> (Option<Spanned<&'a str>>, usize) {
        let (body, end) = marker_body(lines, i, at, true);
        let mut non_blank = body.iter().filter(|l| !l.blank);
        let link = non_blank
            .next()
            .map(|first| self.slice(first.content, lines[end - 1].end().max(first.end())));
        (link, end)
    }

    /// `.. |name| directive:: ...`, with `at` after the first `|`.
    fn substitution_definition(
        &mut self,
        lines: &[Line<'a>],
        i: usize,
        at: usize,
    ) -> Option<(Block<'a>, usize)> {
        let line = lines[i];
        let (name_end, after) = substitution_name(&line.text[at..])?;
        let end = indented_end(lines, i + 1, line.indent);
        let directive = self.directive(lines, i, at + after, end, false)?;
        let name = self.slice(line.content + at, line.content + at + name_end);
        let def = SubstitutionDefinition { name, directive };
        Some((Block::SubstitutionDefinition(def), end))
    }

    /// Parses lines `i..end` as a directive whose name starts at byte `at`
    /// of `lines[i].text`, or `None` if no `name::` followed by a blank or
    /// the line end is there. `spaced` allows one space before `::`.
    fn directive(
        &self,
        lines: &[Line<'a>],
        i: usize,
        at: usize,
        end: usize,
        spaced: bool,
    ) -> Option<Directive<'a>> {
        let line = lines[i];
        let rest = &line.text[at..];
        let name_start = line.content + at;
        let p = rest.find("::")?;
        let name_len = match rest[..p].strip_suffix(' ') {
            Some(name) if spaced => name.len(),
            _ => p,
        };
        if !is_simple_name(&rest[..name_len]) || !followed_by_blank_or_end(rest, p + 2) {
            return None;
        }
        let name = self.slice(name_start, name_start + name_len);

        // Arguments: the rest of the first line, then non-blank lines up to
        // the first option line.
        let first_arg = rest[p + 2..].trim_start();
        let mut arg_start = (!first_arg.is_empty()).then(|| line.end() - first_arg.len());
        let mut arg_end = line.end();
        let mut k = i + 1;
        while k < end && !lines[k].blank && option_marker_end(lines[k].text).is_none() {
            arg_start.get_or_insert(lines[k].content);
            arg_end = lines[k].end();
            k += 1;
        }
        let arguments = arg_start.map(|s| self.slice(s, arg_end));

        let mut options = Vec::new();
        while k < end && !lines[k].blank {
            let Some(q) = option_marker_end(lines[k].text) else {
                break;
            };
            let opt = lines[k];
            let first_value = opt.text[q + 1..].trim_start();
            let mut value_start = (!first_value.is_empty()).then(|| opt.end() - first_value.len());
            let mut value_end = opt.end();
            let mut m = k + 1;
            while m < end && !lines[m].blank && lines[m].indent > opt.indent {
                value_start.get_or_insert(lines[m].content);
                value_end = lines[m].end();
                m += 1;
            }
            let option = DirectiveOption {
                name: self.slice(opt.content + 1, opt.content + q),
                value: value_start.map(|s| self.slice(s, value_end)),
            };
            options.push(self.spanned(option, opt.content, value_end));
            k = m;
        }

        let body = (k..end)
            .find(|&b| !lines[b].blank)
            .map(|b| self.slice(lines[b].start, lines[end - 1].end()));
        Some(Directive {
            name,
            arguments,
            options,
            body,
        })
    }
}

/// Byte ranges of the parts of `text` split at ` : ` (one or more spaces,
/// a colon, one or more spaces), as docutils splits a term's classifiers.
fn classifier_parts(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b':' && i > 0 && b[i - 1] == b' ' && b.get(i + 1) == Some(&b' ') {
            let left = text[..i].trim_end_matches(' ').len();
            if left >= start {
                let right = i + 1 + b[i + 1..].iter().take_while(|&&c| c == b' ').count();
                parts.push((start, left));
                start = right;
                i = right;
                continue;
            }
        }
        i += 1;
    }
    parts.push((start, b.len()));
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_track_offsets_indent_and_trim() {
        let lines = split_lines("a\r\n  b  \n\tc\n \t d\n");
        let lone_cr: Vec<_> = split_lines("x\r y\r\rz").iter().map(|l| l.start).collect();
        assert_eq!(lone_cr, vec![0, 2, 5, 6]);
        let got: Vec<_> = lines
            .iter()
            .map(|l| (l.start, l.indent, l.content, l.text, l.blank))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 0, 0, "a", false),
                (3, 2, 5, "b", false),
                (9, 8, 10, "c", false),
                (12, 9, 15, "d", false),
                (17, 0, 17, "", true),
            ]
        );
    }

    fn enum_parts(text: &str) -> Option<(Option<u32>, usize, EnumStyle, EnumDelimiter)> {
        enumerator(text, None).map(|e| (e.value, e.len, e.style, e.delimiter))
    }

    #[test]
    fn marker_detection() {
        assert!(bullet_marker("- a").is_some());
        assert!(bullet_marker("-").is_some());
        assert!(bullet_marker("--").is_none());
        assert_eq!(bullet_marker("\u{2022} a"), Some((BulletMarker::Bullet, 3)));
        use EnumDelimiter::*;
        use EnumStyle::*;
        assert_eq!(enum_parts("12. x"), Some((Some(12), 3, Arabic, Period)));
        assert_eq!(enum_parts("#. x"), Some((None, 2, Arabic, Period)));
        assert_eq!(enum_parts("1."), Some((Some(1), 2, Arabic, Period)));
        assert_eq!(
            enum_parts("b) x"),
            Some((Some(2), 2, LowerAlpha, RightParen))
        );
        assert_eq!(enum_parts("(C) x"), Some((Some(3), 3, UpperAlpha, Parens)));
        assert_eq!(enum_parts("i. x"), Some((Some(1), 2, LowerRoman, Period)));
        assert_eq!(
            enum_parts("xiv. x"),
            Some((Some(14), 4, LowerRoman, Period))
        );
        assert_eq!(
            enum_parts("MMMM. x"),
            Some((Some(4000), 5, UpperRoman, Period))
        );
        assert_eq!(
            enumerator("i. x", Some(LowerAlpha)).map(|e| e.value),
            Some(Some(9))
        );
        assert!(enumerator("1.x", None).is_none());
        assert!(enumerator("(1. x", None).is_none());
        assert!(enumerator("ab. x", None).is_none());
        assert!(enumerator("iiii. x", None).is_none());
        assert!(enumerator("99999999999. x", None).is_none());
        assert!(is_adornment("===="));
        assert!(!is_adornment("==-="));
        assert!(!is_adornment("== =="));
        assert!(starts_marker("..", ".."));
        assert!(starts_marker(".. x", ".."));
        assert!(!starts_marker("...", ".."));
        assert_eq!(option_marker_end(":alt: x"), Some(4));
        assert_eq!(option_marker_end(":flag:"), Some(5));
        assert_eq!(option_marker_end("::"), None);
        assert_eq!(option_marker_end(":a:b"), None);
    }

    #[test]
    fn roman_numerals() {
        for (text, value) in [
            ("I", 1),
            ("iii", 3),
            ("IV", 4),
            ("VIII", 8),
            ("IX", 9),
            ("XLII", 42),
            ("xc", 90),
            ("CD", 400),
            ("MCMXCIX", 1999),
            ("MMMMCMXCIX", 4999),
        ] {
            assert_eq!(roman_value(text), Some(value), "{text}");
        }
        for text in ["", "IIII", "VX", "IC", "MMMMM", "VV", "XXXX", "DM"] {
            assert_eq!(roman_value(text), None, "{text}");
        }
    }

    /// The canonical numeral for `value`, written the usual way.
    fn to_roman(mut value: u32) -> String {
        let digits = [
            (1000, "M"),
            (900, "CM"),
            (500, "D"),
            (400, "CD"),
            (100, "C"),
            (90, "XC"),
            (50, "L"),
            (40, "XL"),
            (10, "X"),
            (9, "IX"),
            (5, "V"),
            (4, "IV"),
            (1, "I"),
        ];
        let mut out = String::new();
        for (v, digit) in digits {
            while value >= v {
                out.push_str(digit);
                value -= v;
            }
        }
        out
    }

    #[test]
    fn roman_numerals_accept_exactly_the_canonical_forms() {
        let canonical: std::collections::HashMap<String, u32> =
            (1..5000).map(|v| (to_roman(v), v)).collect();
        for (text, &value) in &canonical {
            assert_eq!(roman_value(text), Some(value), "{text}");
        }
        let letters = b"IVXLCDM";
        let mut words = vec![String::new()];
        for _ in 0..5 {
            words = words
                .iter()
                .flat_map(|w| letters.iter().map(move |&c| format!("{w}{}", c as char)))
                .collect();
            for w in &words {
                assert_eq!(roman_value(w), canonical.get(w).copied(), "{w}");
            }
        }
    }

    #[test]
    fn field_markers() {
        assert_eq!(field_marker(":a: b"), Some((2, 3)));
        assert_eq!(field_marker(":a:"), Some((2, 3)));
        assert_eq!(field_marker(":a b:"), Some((4, 5)));
        assert_eq!(field_marker(r":a\: b: c"), Some((6, 7)));
        assert_eq!(field_marker(":a:b: c"), Some((4, 5)));
        assert_eq!(field_marker(":a :"), None);
        assert_eq!(field_marker(": a:"), None);
        assert_eq!(field_marker("::"), None);
        assert_eq!(field_marker(":sub:`x`"), None);
        assert_eq!(field_marker(":a:x"), None);
    }

    /// Option names and arguments, and where the description starts.
    type Opts<'s> = Option<(Vec<(&'s str, Option<&'s str>)>, usize)>;

    fn opts(text: &str) -> Opts<'_> {
        option_marker(text).map(|(spans, at)| {
            let parts = spans
                .iter()
                .map(|o| {
                    (
                        &text[o.name.0..o.name.1],
                        o.argument.map(|(s, e)| &text[s..e]),
                    )
                })
                .collect();
            (parts, at)
        })
    }

    #[test]
    fn option_markers() {
        assert_eq!(opts("-a  all"), Some((vec![("-a", None)], 4)));
        assert_eq!(opts("-a"), Some((vec![("-a", None)], 2)));
        assert_eq!(opts("-f FILE  x"), Some((vec![("-f", Some("FILE"))], 9)));
        assert_eq!(opts("-ofile  x"), Some((vec![("-o", Some("file"))], 8)));
        assert_eq!(
            opts("-a, --all  x"),
            Some((vec![("-a", None), ("--all", None)], 11))
        );
        assert_eq!(
            opts("--out=<a b>  x"),
            Some((vec![("--out", Some("<a b>"))], 13))
        );
        assert_eq!(opts("/V  x"), Some((vec![("/V", None)], 4)));
        // Matches as an option with an argument; with no description the
        // line is text, which `option_item` decides.
        assert_eq!(opts("-a all"), Some((vec![("-a", Some("all"))], 6)));
        assert_eq!(opts("- a"), None);
        assert_eq!(opts("--  x"), None);
    }

    #[test]
    fn target_names() {
        fn name(rest: &str) -> Option<(Option<&str>, usize)> {
            target_name(rest).map(|(n, after)| (n.map(|(s, e)| &rest[s..e]), after))
        }
        assert_eq!(name("a: x"), Some((Some("a"), 2)));
        assert_eq!(name("a b :"), Some((Some("a b"), 5)));
        assert_eq!(name("`a: b`: x"), Some((Some("a: b"), 7)));
        assert_eq!(name(r"a\: b: x"), Some((Some(r"a\: b"), 6)));
        assert_eq!(name("_: x"), Some((None, 2)));
        assert_eq!(name("_ :"), Some((None, 3)));
        assert_eq!(name("a:: x"), None);
        assert_eq!(name("a"), None);
        assert_eq!(name(" a: x"), None);
    }

    #[test]
    fn classifiers_split_on_spaced_colons() {
        assert_eq!(classifier_parts("a : b"), vec![(0, 1), (4, 5)]);
        assert_eq!(
            classifier_parts("a  :  b : c"),
            vec![(0, 1), (6, 7), (10, 11)]
        );
        assert_eq!(classifier_parts("a: b"), vec![(0, 4)]);
        assert_eq!(classifier_parts("a :b"), vec![(0, 4)]);
    }
}
