//! Inline pass: splits one text slice into `Text` runs and inline markup,
//! following the docutils inline markup recognition rules.

use crate::ast::{Inline, Inlines, Span, Spanned};

/// Characters that may precede a start-string, besides whitespace.
const OPENERS: &[char] = &[
    '-', ':', '/', '\'', '"', '<', '(', '[', '{', '「', '『', '（', '【', '〔', '〈', '《', '［',
    '｛', '、', '。', '・', '，', '：',
];

/// Characters that may follow an end-string, besides whitespace.
const CLOSERS: &[char] = &[
    '-', '.', ',', ':', ';', '!', '?', '\\', '/', '\'', '"', ')', ']', '}', '>', '」', '』', '）',
    '】', '〕', '〉', '》', '］', '｝', '、', '。', '！', '？', '，', '．', '：', '；', '・',
];

/// A start-string between one of these pairs (`"*"`, `(*)`) is not markup.
const PAIRS: &[(char, char)] = &[
    ('\'', '\''),
    ('"', '"'),
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('<', '>'),
    ('「', '」'),
    ('『', '』'),
    ('（', '）'),
    ('【', '】'),
    ('〔', '〕'),
    ('〈', '〉'),
    ('《', '》'),
    ('［', '］'),
    ('｛', '｝'),
];

/// Punctuation allowed between the alphanumeric runs of a role or directive
/// name.
const NAME_PUNCT: &[char] = &['-', '_', '+', '.', ':'];

/// URI schemes that docutils links as standalone URIs
/// (`docutils.utils.urischemes`).
const URI_SCHEMES: &[&str] = &[
    "about",
    "acap",
    "addbook",
    "afp",
    "afs",
    "aim",
    "callto",
    "castanet",
    "chttp",
    "cid",
    "crid",
    "data",
    "dav",
    "dict",
    "dns",
    "eid",
    "fax",
    "feed",
    "file",
    "finger",
    "freenet",
    "ftp",
    "go",
    "gopher",
    "gsm-sms",
    "h323",
    "h324",
    "hdl",
    "hnews",
    "http",
    "https",
    "hydra",
    "iioploc",
    "ilu",
    "im",
    "imap",
    "info",
    "ior",
    "ipp",
    "irc",
    "iris.beep",
    "iseek",
    "jar",
    "javascript",
    "jdbc",
    "ldap",
    "lifn",
    "livescript",
    "lrq",
    "mailbox",
    "mailserver",
    "mailto",
    "md5",
    "mid",
    "mocha",
    "modem",
    "mtqp",
    "mupdate",
    "news",
    "nfs",
    "nntp",
    "opaquelocktoken",
    "phone",
    "pop",
    "pop3",
    "pres",
    "printer",
    "prospero",
    "rdar",
    "res",
    "rtsp",
    "rvp",
    "rwhois",
    "rx",
    "sdp",
    "service",
    "shttp",
    "sip",
    "sips",
    "smb",
    "snews",
    "snmp",
    "soap.beep",
    "soap.beeps",
    "ssh",
    "t120",
    "tag",
    "tcp",
    "tel",
    "telephone",
    "telnet",
    "tftp",
    "tip",
    "tn3270",
    "tv",
    "urn",
    "uuid",
    "vemmi",
    "videotex",
    "view-source",
    "wais",
    "whodp",
    "whois++",
    "x-man-page",
    "xmlrpc.beep",
    "xmlrpc.beeps",
    "z39.50r",
    "z39.50s",
];

/// A docutils "simple name": alphanumeric runs joined by single `-_+.:`
/// characters, so it cannot start or end with punctuation or contain `::`.
pub(crate) fn is_simple_name(name: &str) -> bool {
    let mut prev_punct = true;
    for c in name.chars() {
        if c.is_alphanumeric() {
            prev_punct = false;
        } else if NAME_PUNCT.contains(&c) && !prev_punct {
            prev_punct = true;
        } else {
            return false;
        }
    }
    !prev_punct
}

/// End of each prefix of the simple name that starts at byte 0 of `text`,
/// shortest first. Every prefix ends after an alphanumeric run.
fn simple_name_ends(text: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut chars = text.char_indices().peekable();
    loop {
        let mut end = None;
        while let Some(&(k, c)) = chars.peek() {
            if !c.is_alphanumeric() {
                break;
            }
            end = Some(k + c.len_utf8());
            chars.next();
        }
        let Some(end) = end else {
            break;
        };
        ends.push(end);
        match chars.peek() {
            Some(&(_, c)) if NAME_PUNCT.contains(&c) => {
                chars.next();
            }
            _ => break,
        }
    }
    ends
}

/// Splits reference content `label <target>` when it ends with `<...>`
/// preceded by whitespace. Returns the label's end and the target's range,
/// both relative to `content`; without a target the label is everything.
pub(crate) fn split_reference(content: &str) -> (usize, Option<std::ops::Range<usize>>) {
    let split = content
        .strip_suffix('>')
        .and_then(|inner| inner.rfind('<'))
        .filter(|&p| content[..p].ends_with(char::is_whitespace) && p + 1 < content.len() - 1);
    match split {
        Some(p) => (
            content[..p].trim_end().len(),
            Some(p + 1..content.len() - 1),
        ),
        None => (content.len(), None),
    }
}

/// Parses `text`, which starts at absolute byte `offset` in the source.
pub(crate) fn parse_inlines(text: &str, offset: u32) -> Inlines<'_> {
    let mut scanner = Scanner {
        text,
        offset,
        out: Vec::new(),
        pending: 0,
        no_end_after: [usize::MAX; EndKind::COUNT],
        no_name_before: 0,
    };
    scanner.run();
    link_standalone(text, offset, scanner.out)
}

/// End-string searches that are memoized: once a search from `cs` fails,
/// every later search of the same kind fails too, because candidate
/// validity depends only on the candidate position.
#[derive(Clone, Copy)]
enum EndKind {
    Literal,
    Strong,
    Emphasis,
    Interpreted,
    Backtick,
    Substitution,
}

impl EndKind {
    const COUNT: usize = 6;
}

struct Scanner<'a> {
    text: &'a str,
    offset: u32,
    out: Inlines<'a>,
    /// Start of the text run not yet pushed.
    pending: usize,
    no_end_after: [usize; EndKind::COUNT],
    /// A reference name tried before this position failed, and so would
    /// every name starting inside it.
    no_name_before: usize,
}

impl<'a> Scanner<'a> {
    fn run(&mut self) {
        let bytes = self.text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            i = match bytes[i] {
                b'\\' => i + 1 + self.char_len(i + 1),
                b'`' if bytes.get(i + 1) == Some(&b'`') => self.literal(i),
                b'`' => self.interpreted(i),
                b'*' if bytes.get(i + 1) == Some(&b'*') => {
                    self.delimited(i, "**", EndKind::Strong, Inline::Strong)
                }
                b'*' => self.delimited(i, "*", EndKind::Emphasis, Inline::Emphasis),
                b'_' if bytes.get(i + 1) == Some(&b'`') => self.inline_target(i),
                b'|' if bytes.get(i + 1) != Some(&b'|') => self.substitution(i),
                b'[' => self.footnote_reference(i),
                b':' => self.role(i),
                _ => self.named_reference(i),
            };
        }
        self.flush(bytes.len());
    }

    fn char_len(&self, i: usize) -> usize {
        self.text[i..].chars().next().map_or(0, char::len_utf8)
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.offset + start as u32, self.offset + end as u32)
    }

    fn spanned_slice(&self, start: usize, end: usize) -> Spanned<&'a str> {
        Spanned::new(&self.text[start..end], self.span(start, end))
    }

    fn flush(&mut self, upto: usize) {
        if upto > self.pending {
            let text = &self.text[self.pending..upto];
            let span = self.span(self.pending, upto);
            self.out.push(Spanned::new(Inline::Text(text), span));
        }
        self.pending = upto;
    }

    /// Pushes markup covering `start..end` and returns `end`.
    fn emit(&mut self, start: usize, end: usize, node: Inline<'a>) -> usize {
        self.flush(start);
        self.out.push(Spanned::new(node, self.span(start, end)));
        self.pending = end;
        end
    }

    /// Whether markup may start at `s`: at the text start, or after
    /// whitespace or an opener.
    fn prefix_ok(&self, s: usize) -> bool {
        self.text[..s]
            .chars()
            .next_back()
            .is_none_or(|p| p.is_whitespace() || OPENERS.contains(&p))
    }

    /// Whether markup may end at `e`: at the text end, or before whitespace
    /// or a closer.
    fn suffix_ok(&self, e: usize) -> bool {
        self.text[e..]
            .chars()
            .next()
            .is_none_or(|n| n.is_whitespace() || CLOSERS.contains(&n))
    }

    /// Start-string at `s..e`: preceded by text start, whitespace or an
    /// opener, followed by non-whitespace, and not enclosed in a quote pair.
    fn start_ok(&self, s: usize, e: usize) -> bool {
        let Some(next) = self.text[e..].chars().next() else {
            return false;
        };
        if next.is_whitespace() {
            return false;
        }
        match self.text[..s].chars().next_back() {
            None => true,
            Some(p) if p.is_whitespace() => true,
            Some(p) if OPENERS.contains(&p) => !PAIRS.iter().any(|&(o, c)| o == p && c == next),
            Some(_) => false,
        }
    }

    /// End-string at `s..e`: preceded by non-whitespace, followed by text
    /// end, whitespace or a closer.
    fn end_ok(&self, s: usize, e: usize) -> bool {
        let prev_ok = self.text[..s]
            .chars()
            .next_back()
            .is_some_and(|p| !p.is_whitespace());
        prev_ok && self.suffix_ok(e)
    }

    /// Finds the first valid end-string after the non-empty content that
    /// starts at `cs`. `probe` returns the end-string lengths to try at a
    /// candidate position, in order.
    fn find_end(
        &mut self,
        cs: usize,
        kind: EndKind,
        escapes: bool,
        probe: impl Fn(&str) -> Vec<usize>,
    ) -> Option<(usize, usize)> {
        if cs >= self.no_end_after[kind as usize] {
            return None;
        }
        let bytes = self.text.as_bytes();
        let mut j = cs;
        while j < bytes.len() {
            if escapes && bytes[j] == b'\\' {
                j += 1 + self.char_len(j + 1);
                continue;
            }
            if j > cs {
                for len in probe(&self.text[j..]) {
                    if self.end_ok(j, j + len) {
                        return Some((j, len));
                    }
                }
            }
            j += self.char_len(j);
        }
        self.no_end_after[kind as usize] = cs;
        None
    }

    /// `*emphasis*` and `**strong**`. Returns the next scan position.
    fn delimited(
        &mut self,
        i: usize,
        delim: &'static str,
        kind: EndKind,
        node: fn(&'a str) -> Inline<'a>,
    ) -> usize {
        let cs = i + delim.len();
        if !self.start_ok(i, cs) {
            return cs;
        }
        let probe = |rest: &str| {
            if rest.starts_with(delim) {
                vec![delim.len()]
            } else {
                Vec::new()
            }
        };
        match self.find_end(cs, kind, true, probe) {
            Some((j, len)) => self.emit(i, j + len, node(&self.text[cs..j])),
            None => cs,
        }
    }

    /// ``` ``literal`` ```: no escapes inside.
    fn literal(&mut self, i: usize) -> usize {
        let cs = i + 2;
        if !self.start_ok(i, cs) {
            return cs;
        }
        let probe = |rest: &str| {
            if rest.starts_with("``") {
                vec![2]
            } else {
                Vec::new()
            }
        };
        match self.find_end(cs, EndKind::Literal, false, probe) {
            Some((j, len)) => self.emit(i, j + len, Inline::Literal(&self.text[cs..j])),
            None => cs,
        }
    }

    /// The end-strings of interpreted text and phrase references at a
    /// backquote: an optional `:role:` suffix, then an optional `_` or `__`,
    /// longest first.
    fn interpreted_ends(rest: &str) -> Vec<usize> {
        if !rest.starts_with('`') {
            return Vec::new();
        }
        let mut roles = Vec::new();
        if let Some(name) = rest[1..].strip_prefix(':') {
            for end in simple_name_ends(name).into_iter().rev() {
                if name[end..].starts_with(':') {
                    roles.push(end + 2);
                }
            }
        }
        roles.push(0);
        let mut out = Vec::new();
        for role in roles {
            let after = &rest[1 + role..];
            for refend in ["__", "_"] {
                if after.starts_with(refend) {
                    out.push(1 + role + refend.len());
                }
            }
            out.push(1 + role);
        }
        out
    }

    /// Splits the end-string `` `suffix `` at `j..j + len` into the role
    /// name's range and the number of trailing underscores.
    fn suffix_parts(&self, j: usize, len: usize) -> (Option<(usize, usize)>, usize) {
        let suffix = &self.text[j + 1..j + len];
        let underscores = suffix.len() - suffix.trim_end_matches('_').len();
        let role = &suffix[..suffix.len() - underscores];
        let name = (role.len() > 2).then(|| (j + 2, j + 1 + role.len() - 1));
        (name, underscores)
    }

    /// `` `interpreted` ``, `` `text`:role: ``, `` `reference`_ `` and
    /// `` `anonymous`__ ``.
    fn interpreted(&mut self, i: usize) -> usize {
        let cs = i + 1;
        if !self.start_ok(i, cs) {
            return cs;
        }
        let Some((j, len)) = self.find_end(cs, EndKind::Interpreted, true, Self::interpreted_ends)
        else {
            return cs;
        };
        let node = match self.suffix_parts(j, len) {
            (None, 0) => Inline::Interpreted(&self.text[cs..j]),
            (None, n) => self.reference(cs, j, n == 2),
            (Some((s, e)), 0) => Inline::Role {
                name: self.spanned_slice(s, e),
                content: self.spanned_slice(cs, j),
            },
            // A role and a reference suffix together are an error in
            // docutils; the text stays as it is.
            (Some(_), _) => return j + len,
        };
        self.emit(i, j + len, node)
    }

    /// Splits `label <target>` when the content ends with `<...>` preceded
    /// by whitespace; otherwise the whole content is the label.
    fn reference(&self, cs: usize, ce: usize, anonymous: bool) -> Inline<'a> {
        let (label_end, target) = split_reference(&self.text[cs..ce]);
        let label = self.spanned_slice(cs, cs + label_end);
        let target = target.map(|t| self.spanned_slice(cs + t.start, cs + t.end));
        Inline::Reference {
            label,
            target,
            anonymous,
        }
    }

    /// `` :name:`content` ``.
    fn role(&mut self, i: usize) -> usize {
        let Some(q) = self.role_name_end(i) else {
            return i + 1;
        };
        let cs = q + 2;
        if !self.start_ok(i, cs) {
            return cs;
        }
        let Some((j, len)) = self.find_end(cs, EndKind::Interpreted, true, Self::interpreted_ends)
        else {
            return cs;
        };
        if len > 1 {
            // A second role or a reference suffix: an error in docutils.
            return j + len;
        }
        let node = Inline::Role {
            name: self.spanned_slice(i + 1, q),
            content: self.spanned_slice(cs, j),
        };
        self.emit(i, j + len, node)
    }

    /// For a `:` at `i`, the position of the `:` that closes a valid role
    /// name and is directly followed by a backtick.
    fn role_name_end(&self, i: usize) -> Option<usize> {
        let rest = &self.text[i + 1..];
        let mut prev_punct = true;
        for (k, c) in rest.char_indices() {
            if c.is_alphanumeric() {
                prev_punct = false;
            } else if NAME_PUNCT.contains(&c) && !prev_punct {
                if c == ':' && rest[k + 1..].starts_with('`') {
                    return Some(i + 1 + k);
                }
                prev_punct = true;
            } else {
                return None;
            }
        }
        None
    }

    /// `` _`target` ``.
    fn inline_target(&mut self, i: usize) -> usize {
        let cs = i + 2;
        if !self.start_ok(i, cs) {
            return cs;
        }
        let probe = |rest: &str| {
            if rest.starts_with('`') {
                vec![1]
            } else {
                Vec::new()
            }
        };
        match self.find_end(cs, EndKind::Backtick, true, probe) {
            Some((j, len)) => self.emit(i, j + len, Inline::InlineTarget(&self.text[cs..j])),
            None => cs,
        }
    }

    /// `|name|`, `|name|_`, and `|name|__`.
    fn substitution(&mut self, i: usize) -> usize {
        let cs = i + 1;
        if !self.start_ok(i, cs) {
            return cs;
        }
        let probe = |rest: &str| {
            if !rest.starts_with('|') {
                return Vec::new();
            }
            let underscores = rest[1..].bytes().take(2).take_while(|&c| c == b'_').count();
            (0..=underscores).rev().map(|n| 1 + n).collect()
        };
        let Some((j, len)) = self.find_end(cs, EndKind::Substitution, true, probe) else {
            return cs;
        };
        let node = Inline::SubstitutionReference {
            name: self.spanned_slice(cs, j),
            reference: len > 1,
            anonymous: len > 2,
        };
        self.emit(i, j + len, node)
    }

    /// `[1]_`, `[#]_`, `[#name]_`, `[*]_`, and `[label]_`.
    fn footnote_reference(&mut self, i: usize) -> usize {
        let next = i + 1;
        if !self.prefix_ok(i) {
            return next;
        }
        let rest = &self.text[next..];
        // Labels hold only name characters, so the search stops early and
        // a run of `[` stays linear.
        let label_len = rest
            .find(|c: char| {
                !(c.is_alphanumeric() || NAME_PUNCT.contains(&c) || c == '#' || c == '*')
            })
            .unwrap_or(rest.len());
        if !rest[label_len..].starts_with(']') {
            return next;
        }
        let close = label_len;
        let label = &rest[..close];
        let end = next + close + 2;
        if !rest[close + 1..].starts_with('_') || !self.suffix_ok(end) {
            return next;
        }
        let footnote = (!label.is_empty() && label.bytes().all(|c| c.is_ascii_digit()))
            || label == "#"
            || label == "*"
            || label.strip_prefix('#').is_some_and(is_simple_name);
        let node = if footnote {
            Inline::FootnoteReference(label)
        } else if is_simple_name(label) {
            Inline::CitationReference(label)
        } else {
            return next;
        };
        self.emit(i, end, node)
    }

    /// `name_` and `name__`. Any other character is skipped.
    fn named_reference(&mut self, i: usize) -> usize {
        let next = i + self.char_len(i);
        if i < self.no_name_before
            || !self.text[i..].starts_with(char::is_alphanumeric)
            || !self.prefix_ok(i)
        {
            return next;
        }
        let ends = simple_name_ends(&self.text[i..]);
        for &end in ends.iter().rev() {
            let e = i + end;
            for refend in ["__", "_"] {
                if self.text[e..].starts_with(refend) && self.suffix_ok(e + refend.len()) {
                    let node = Inline::Reference {
                        label: self.spanned_slice(i, e),
                        target: None,
                        anonymous: refend.len() == 2,
                    };
                    return self.emit(i, e + refend.len(), node);
                }
            }
        }
        self.no_name_before = i + ends.last().copied().unwrap_or(0);
        next
    }
}

/// Splits the `Text` nodes of `inlines` at standalone URIs and email
/// addresses, as docutils does for the text between markup.
fn link_standalone<'a>(text: &'a str, offset: u32, inlines: Inlines<'a>) -> Inlines<'a> {
    let mut out = Vec::with_capacity(inlines.len());
    for node in inlines {
        let Inline::Text(run) = node.node else {
            out.push(node);
            continue;
        };
        let base = node.span.start as usize - offset as usize;
        let mut start = 0;
        while let Some((s, e)) = find_link(&run[start..]) {
            let (s, e) = (start + s, start + e);
            let at = |k: usize| offset + (base + k) as u32;
            if s > start {
                out.push(Spanned::new(
                    Inline::Text(&run[start..s]),
                    Span::new(at(start), at(s)),
                ));
            }
            out.push(Spanned::new(
                Inline::StandaloneLink(&text[base + s..base + e]),
                Span::new(at(s), at(e)),
            ));
            start = e;
        }
        if start < run.len() {
            let span = Span::new(offset + (base + start) as u32, node.span.end);
            out.push(Spanned::new(Inline::Text(&run[start..]), span));
        }
    }
    out
}

/// URI characters; a backslash stands for an escaped character.
fn is_uric(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"-_.!~*'()[];/:@&=+$,%\\".contains(&c)
}

/// Characters a URI may end with.
fn is_urilast(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"_~*/=+".contains(&c)
}

fn is_emailc(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"-_!~*'{|}/#?^`&=+$%\\".contains(&c)
}

/// Finds the first standalone URI or email address in `run`, treating the
/// start and end of `run` as boundaries. Like docutils, a match whose
/// scheme is not a known URI scheme stops the search.
fn find_link(run: &str) -> Option<(usize, usize)> {
    let b = run.as_bytes();
    let boundary_before = |k: usize| {
        run[..k]
            .chars()
            .next_back()
            .is_none_or(|p| p.is_whitespace() || OPENERS.contains(&p))
    };
    let boundary_after = |k: usize| {
        run[k..]
            .chars()
            .next()
            .is_none_or(|n| n.is_whitespace() || CLOSERS.contains(&n))
    };
    let mut no_uri_before = 0;
    let mut no_email_before = 0;
    for (k, c) in run.char_indices() {
        if !c.is_ascii() || !boundary_before(k) {
            continue;
        }
        if k >= no_uri_before && c.is_ascii_alphabetic() {
            match absolute_uri(b, k, &boundary_after) {
                Ok((end, scheme)) => {
                    let known = URI_SCHEMES.contains(&run[k..scheme].to_ascii_lowercase().as_str());
                    return known.then_some((k, end));
                }
                Err(run_end) => no_uri_before = run_end,
            }
        }
        if k >= no_email_before && is_emailc(c as u8) {
            match email(b, k, &boundary_after) {
                Ok(end) => return Some((k, end)),
                Err(run_end) => no_email_before = run_end,
            }
        }
    }
    None
}

/// Candidate ends of `uric* uri_end` starting at `from`, longest first.
fn uri_part_ends(b: &[u8], from: usize) -> Vec<usize> {
    let run = b[from..].iter().take_while(|&&c| is_uric(c)).count();
    (from + 1..=from + run)
        .rev()
        .filter(|&e| is_urilast(b[e - 1]) || b.get(e) == Some(&b'>'))
        .collect()
}

/// An absolute URI at `k`: `Ok((end, scheme_end))` on a match, or
/// `Err(run_end)` when there is none, so that every start before `run_end`
/// fails too: a later start sees the same scheme run, or a subset of the
/// same candidate ends.
fn absolute_uri(
    b: &[u8],
    k: usize,
    boundary_after: &impl Fn(usize) -> bool,
) -> Result<(usize, usize), usize> {
    let scheme_end = k + b[k..]
        .iter()
        .take_while(|&&c| c.is_ascii_alphanumeric() || b".+-".contains(&c))
        .count();
    if b.get(scheme_end) != Some(&b':') {
        return Err(scheme_end);
    }
    // `(//?)?` needs no case of its own: `/` is a URI character, so the
    // ends after `scheme:` already cover it. A query or fragment can only
    // follow the end of the URI character run, so these loops stay short.
    for main in uri_part_ends(b, scheme_end + 1) {
        for query in optional_part(b, main, b'?') {
            for fragment in optional_part(b, query, b'#') {
                if boundary_after(fragment) {
                    return Ok((fragment, scheme_end));
                }
            }
        }
    }
    Err(k + b[k..]
        .iter()
        .take_while(|&&c| is_uric(c) || c == b'?' || c == b'#')
        .count())
}

/// Ends of an optional `<mark> uric* uri_end` part at `at`, longest first,
/// then `at` itself for the part left out.
fn optional_part(b: &[u8], at: usize, mark: u8) -> Vec<usize> {
    let mut ends = if b.get(at) == Some(&mark) {
        uri_part_ends(b, at + 1)
    } else {
        Vec::new()
    };
    ends.push(at);
    ends
}

/// An email address at `k`: `name@host` where both parts are dot-separated
/// runs of email characters and the host ends with a URI end character.
fn email(b: &[u8], k: usize, boundary_after: &impl Fn(usize) -> bool) -> Result<usize, usize> {
    let run_end = k + b[k..]
        .iter()
        .take_while(|&&c| is_emailc(c) || c == b'.' || c == b'@')
        .count();
    // The name: emailc+ (. emailc+)*, then `@`.
    let mut p = k;
    loop {
        let n = b[p..]
            .iter()
            .take_while(|&&c| is_emailc(c) && c != b'@')
            .count();
        if n == 0 {
            return Err(run_end);
        }
        p += n;
        match b.get(p) {
            Some(b'.') => p += 1,
            Some(b'@') if b[p - 1] != b'\\' => break,
            _ => return Err(run_end),
        }
    }
    // The host: emailc+ (. emailc*)*, then one URI end character; try the
    // longest end first.
    let host = p + 1;
    if !b.get(host).is_some_and(|&c| is_emailc(c)) {
        return Err(run_end);
    }
    let host_end = host
        + b[host..]
            .iter()
            .take_while(|&&c| is_emailc(c) || c == b'.')
            .count();
    (host + 2..=(host_end + 1).min(b.len()))
        .rev()
        .find(|&e| {
            let last = b[e - 1];
            (is_urilast(last) || (is_uric(last) && b.get(e) == Some(&b'>'))) && boundary_after(e)
        })
        .ok_or(run_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_names() {
        assert!(is_simple_name("code-block"));
        assert!(is_simple_name("py:func"));
        assert!(is_simple_name("a_b+c.d"));
        assert!(!is_simple_name(""));
        assert!(!is_simple_name("-a"));
        assert!(!is_simple_name("a-"));
        assert!(!is_simple_name("a::b"));
        assert!(!is_simple_name("a b"));
        assert_eq!(simple_name_ends("a_b-c_ d"), vec![1, 3, 5]);
        assert_eq!(simple_name_ends("_a"), Vec::<usize>::new());
    }

    #[test]
    fn links() {
        fn link(s: &str) -> Option<&str> {
            find_link(s).map(|(a, b)| &s[a..b])
        }
        assert_eq!(
            link("see https://example.com."),
            Some("https://example.com")
        );
        assert_eq!(link("(http://a.b/c?d=1#e)"), Some("http://a.b/c?d=1#e"));
        assert_eq!(link("mail me@example.com now"), Some("me@example.com"));
        assert_eq!(link("foo:bar http://x"), None);
        assert_eq!(link("Note: text"), None);
        assert_eq!(link("a/http://x"), Some("http://x"));
        assert_eq!(link("ahttp://x"), None);
    }
}
