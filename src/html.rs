//! HTML renderer. A first pass collects hyperlink targets, footnote
//! numbers, and substitution definitions so that references resolve the way
//! docutils resolves them.

use std::collections::HashMap;
use std::fmt::Write;

use crate::ast::*;
use crate::inline::parse_inlines;

/// Directive bodies are parsed while rendering; past this nesting depth a
/// body is shown as preformatted text instead of being parsed again.
const MAX_DIRECTIVE_DEPTH: usize = 32;

/// Indirect targets (`.. _a: b_`) are followed this many times at most.
const MAX_INDIRECT: usize = 16;

/// Symbols for `[*]` footnotes, in docutils order.
const SYMBOLS: &[&str] = &[
    "*", "\u{2020}", "\u{2021}", "\u{00a7}", "\u{00b6}", "#", "\u{2660}", "\u{2665}", "\u{2666}",
    "\u{2663}",
];

pub(crate) fn render(doc: &Document<'_>) -> String {
    let mut context = Context::default();
    context.collect_blocks(&doc.blocks, 0);
    context.number_footnotes();
    let mut renderer = Renderer {
        source: doc.source,
        context,
        out: String::new(),
        anonymous_next: 0,
        auto_next: 0,
        symbol_next: 0,
        substitution_depth: 0,
    };
    renderer.blocks(&doc.blocks, 0);
    renderer.out
}

/// What a reference name points at.
#[derive(Debug, Clone)]
enum Link {
    Uri(String),
    /// Another reference name, from `.. _a: b_`.
    Name(String),
}

/// A footnote's id and the number or symbol it shows.
#[derive(Debug, Clone)]
struct Note {
    id: String,
    mark: String,
}

#[derive(Default)]
struct Context<'a> {
    /// Explicit targets, by normalized name.
    targets: HashMap<String, Link>,
    /// Section titles and inline targets, used when no explicit target has
    /// the name.
    implicit: HashMap<String, String>,
    anonymous: Vec<Link>,
    substitutions: HashMap<String, Directive<'a>>,
    /// Footnotes in document order: span start and label.
    footnotes: Vec<(u32, String)>,
    /// Footnote by span start, once numbered.
    notes: HashMap<u32, Note>,
    /// Footnote by label (`1`, `#name`), for references.
    note_labels: HashMap<String, Note>,
    auto_notes: Vec<Note>,
    symbol_notes: Vec<Note>,
    /// Directive bodies parsed in the first pass, by body span start.
    bodies: HashMap<u32, Blocks<'a>>,
}

impl<'a> Context<'a> {
    fn collect_blocks(&mut self, blocks: &[Spanned<Block<'a>>], depth: usize) {
        for b in blocks {
            self.collect_block(b, depth);
        }
    }

    fn collect_block(&mut self, b: &Spanned<Block<'a>>, depth: usize) {
        match &b.node {
            Block::Heading { title, .. } => {
                let name = plain(title);
                self.implicit
                    .entry(normalize(&name))
                    .or_insert_with(|| format!("#{}", anchor(&name)));
                self.collect_inlines(title);
            }
            Block::Paragraph(i) | Block::Attribution(i) => self.collect_inlines(i),
            Block::BulletList { items, .. } | Block::EnumeratedList { items, .. } => {
                for item in items {
                    self.collect_blocks(&item.node.blocks, depth);
                }
            }
            Block::BlockQuote(children) => self.collect_blocks(children, depth),
            Block::DefinitionList(items) => {
                for item in items {
                    self.collect_inlines(&item.node.term);
                    self.collect_blocks(&item.node.definition, depth);
                }
            }
            Block::FieldList(fields) => {
                for field in fields {
                    self.collect_inlines(&field.node.name);
                    self.collect_blocks(&field.node.body, depth);
                }
            }
            Block::OptionList(items) => {
                for item in items {
                    self.collect_blocks(&item.node.description, depth);
                }
            }
            Block::LineBlock(lines) => {
                for line in lines {
                    self.collect_inlines(&line.node.content);
                }
            }
            Block::Table(table) => {
                for row in table.head.iter().chain(&table.body) {
                    for cell in &row.node.cells {
                        for line in cell.node.paragraphs.iter().flatten() {
                            self.collect_inlines(&line.node);
                        }
                    }
                }
            }
            Block::Footnote(f) => {
                self.footnotes
                    .push((b.span.start, f.label.node.to_string()));
                self.collect_blocks(&f.blocks, depth);
            }
            Block::Citation(c) => self.collect_blocks(&c.blocks, depth),
            Block::Target(t) => {
                let link = match &t.link {
                    Some(link) => target_link(link.node),
                    None => {
                        let name = t.name.as_ref().map_or("", |n| n.node);
                        Link::Uri(format!("#{}", anchor(&unescape(name))))
                    }
                };
                match &t.name {
                    Some(name) => {
                        self.targets
                            .entry(normalize(&unescape(name.node)))
                            .or_insert(link);
                    }
                    None => self.anonymous.push(link),
                }
            }
            Block::SubstitutionDefinition(s) => {
                self.substitutions
                    .entry(normalize_space(&unescape(s.name.node)))
                    .or_insert_with(|| s.directive.clone());
            }
            Block::Directive(d) => {
                if let (Some(body), true) = (&d.body, depth < MAX_DIRECTIVE_DEPTH) {
                    let nested = d.parse_body();
                    self.collect_blocks(&nested, depth + 1);
                    self.bodies.insert(body.span.start, nested);
                }
            }
            _ => {}
        }
    }

    fn collect_inlines(&mut self, inlines: &[Spanned<Inline<'a>>]) {
        for i in inlines {
            match &i.node {
                Inline::InlineTarget(name) => {
                    let name = unescape(name);
                    self.implicit
                        .insert(normalize(&name), format!("#{}", anchor(&name)));
                }
                Inline::Reference {
                    label,
                    target: Some(target),
                    anonymous: false,
                } => {
                    let link = embedded_link(target.node);
                    self.targets
                        .entry(normalize(&unescape(label.node)))
                        .or_insert(link);
                }
                _ => {}
            }
        }
    }

    /// Numbers auto-numbered footnotes in document order, skipping the
    /// numbers that manual footnotes use, and gives `[*]` footnotes
    /// symbols.
    fn number_footnotes(&mut self) {
        let manual: Vec<u64> = self
            .footnotes
            .iter()
            .filter_map(|(_, label)| label.parse().ok())
            .collect();
        let mut next = 1u64;
        let mut symbols = 0usize;
        for (start, label) in std::mem::take(&mut self.footnotes) {
            let note = if label.starts_with('#') {
                while manual.contains(&next) {
                    next += 1;
                }
                let note = Note {
                    id: format!("footnote-{next}"),
                    mark: next.to_string(),
                };
                next += 1;
                if label == "#" {
                    self.auto_notes.push(note.clone());
                }
                note
            } else if label == "*" {
                let mark = symbol(symbols);
                symbols += 1;
                let note = Note {
                    id: format!("footnote-symbol-{symbols}"),
                    mark,
                };
                self.symbol_notes.push(note.clone());
                note
            } else {
                Note {
                    id: format!("footnote-{label}"),
                    mark: label.clone(),
                }
            };
            if label != "#" && label != "*" {
                self.note_labels
                    .entry(normalize(&label))
                    .or_insert(note.clone());
            }
            self.notes.insert(start, note);
        }
    }

    /// The URL a reference name leads to, following indirect targets.
    fn resolve(&self, name: &str) -> String {
        let mut name = normalize(name);
        for _ in 0..MAX_INDIRECT {
            match self.targets.get(&name) {
                Some(Link::Uri(uri)) => return uri.clone(),
                Some(Link::Name(next)) => name = normalize(next),
                None => break,
            }
        }
        self.implicit
            .get(&name)
            .cloned()
            .unwrap_or_else(|| format!("#{}", anchor(&name)))
    }

    fn link_href(&self, link: &Link) -> String {
        match link {
            Link::Uri(uri) => uri.clone(),
            Link::Name(name) => self.resolve(name),
        }
    }
}

/// `n` as a footnote symbol: `*`, `†`, ..., then `**`, `††`, ...
fn symbol(n: usize) -> String {
    SYMBOLS[n % SYMBOLS.len()].repeat(n / SYMBOLS.len() + 1)
}

/// The link of a `.. _name: link` target.
fn target_link(raw: &str) -> Link {
    let joined: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(name) = reference_name(&joined) {
        return Link::Name(name);
    }
    Link::Uri(uri(raw))
}

/// The link inside `` `label <link>`_ ``: a URI, or `name_` for another
/// target.
fn embedded_link(raw: &str) -> Link {
    match raw.strip_suffix('_') {
        Some(name) if !name.ends_with('\\') && !raw.contains("://") => {
            Link::Name(unescape(name.trim_matches('`')))
        }
        _ => Link::Uri(uri(raw)),
    }
}

/// `name_` or `` `phrase`_ `` as a whole: the referenced name.
fn reference_name(text: &str) -> Option<String> {
    let name = text.strip_suffix('_')?;
    if name.ends_with('\\') {
        return None;
    }
    if let Some(phrase) = name.strip_prefix('`').and_then(|n| n.strip_suffix('`')) {
        return (!phrase.is_empty()).then(|| unescape(phrase));
    }
    crate::inline::is_simple_name(name).then(|| name.to_string())
}

/// A URI with unescaped whitespace removed; a bare email address gets
/// `mailto:`.
fn uri(raw: &str) -> String {
    let uri: String = unescape(raw).split_whitespace().collect();
    if uri.contains('@') && !uri.contains(':') {
        format!("mailto:{uri}")
    } else {
        uri
    }
}

struct Renderer<'a> {
    source: &'a str,
    context: Context<'a>,
    out: String,
    anonymous_next: usize,
    auto_next: usize,
    symbol_next: usize,
    substitution_depth: usize,
}

impl<'a> Renderer<'a> {
    fn blocks(&mut self, blocks: &[Spanned<Block<'a>>], depth: usize) {
        for b in blocks {
            self.block(b, depth);
        }
    }

    fn block(&mut self, b: &Spanned<Block<'a>>, depth: usize) {
        match &b.node {
            Block::Heading { level, title, .. } => {
                let n = (*level).clamp(1, 6);
                let _ = write!(self.out, "<h{n} id=\"");
                escape(&mut self.out, &anchor(&plain(title)));
                self.out.push_str("\">");
                self.inlines(title);
                let _ = writeln!(self.out, "</h{n}>");
            }
            Block::Paragraph(content) => {
                self.out.push_str("<p>");
                self.inlines(content);
                self.out.push_str("</p>\n");
            }
            Block::BulletList { items, .. } => {
                self.out.push_str("<ul>\n");
                self.list_items(items, depth);
                self.out.push_str("</ul>\n");
            }
            Block::EnumeratedList {
                start,
                items,
                style,
                ..
            } => {
                self.out.push_str("<ol");
                let kind = match style {
                    EnumStyle::LowerAlpha => "a",
                    EnumStyle::UpperAlpha => "A",
                    EnumStyle::LowerRoman => "i",
                    EnumStyle::UpperRoman => "I",
                    _ => "",
                };
                if !kind.is_empty() {
                    let _ = write!(self.out, " type=\"{kind}\"");
                }
                if let Some(n) = start.filter(|&n| n != 1) {
                    let _ = write!(self.out, " start=\"{n}\"");
                }
                self.out.push_str(">\n");
                self.list_items(items, depth);
                self.out.push_str("</ol>\n");
            }
            Block::LiteralBlock(text) => {
                self.out.push_str("<pre>");
                escape(&mut self.out, &dedent(text));
                self.out.push_str("</pre>\n");
            }
            Block::DoctestBlock(text) => {
                self.out.push_str("<pre class=\"doctest-block\">");
                escape(&mut self.out, &dedent(text));
                self.out.push_str("</pre>\n");
            }
            Block::BlockQuote(children) => {
                self.out.push_str("<blockquote>\n");
                self.blocks(children, depth + 1);
                self.out.push_str("</blockquote>\n");
            }
            Block::Attribution(content) => {
                self.out.push_str("<p class=\"attribution\">\u{2014}");
                self.inlines(content);
                self.out.push_str("</p>\n");
            }
            Block::DefinitionList(items) => {
                self.out.push_str("<dl>\n");
                for item in items {
                    self.out.push_str("<dt>");
                    self.inlines(&item.node.term);
                    for c in &item.node.classifiers {
                        self.out.push_str(" <span class=\"classifier\">");
                        self.inlines(&c.node);
                        self.out.push_str("</span>");
                    }
                    self.out.push_str("</dt>\n<dd>\n");
                    self.blocks(&item.node.definition, depth + 1);
                    self.out.push_str("</dd>\n");
                }
                self.out.push_str("</dl>\n");
            }
            Block::FieldList(fields) => {
                self.out.push_str("<dl class=\"field-list\">\n");
                for field in fields {
                    self.out.push_str("<dt>");
                    self.inlines(&field.node.name);
                    self.out.push_str("</dt>\n<dd>\n");
                    self.blocks(&field.node.body, depth + 1);
                    self.out.push_str("</dd>\n");
                }
                self.out.push_str("</dl>\n");
            }
            Block::OptionList(items) => {
                self.out.push_str("<dl class=\"option-list\">\n");
                for item in items {
                    self.out.push_str("<dt>");
                    for (k, option) in item.node.options.iter().enumerate() {
                        if k > 0 {
                            self.out.push_str(", ");
                        }
                        self.option(&option.node);
                    }
                    self.out.push_str("</dt>\n<dd>\n");
                    self.blocks(&item.node.description, depth + 1);
                    self.out.push_str("</dd>\n");
                }
                self.out.push_str("</dl>\n");
            }
            Block::LineBlock(lines) => self.line_block(lines),
            Block::Table(table) => self.table(table),
            Block::Footnote(f) => {
                let note = self
                    .context
                    .notes
                    .get(&b.span.start)
                    .cloned()
                    .unwrap_or(Note {
                        id: String::new(),
                        mark: f.label.node.to_string(),
                    });
                self.out.push_str("<aside class=\"footnote\" id=\"");
                escape(&mut self.out, &note.id);
                self.out.push_str("\">\n<span class=\"label\">[");
                escape(&mut self.out, &note.mark);
                self.out.push_str("]</span>\n");
                self.blocks(&f.blocks, depth + 1);
                self.out.push_str("</aside>\n");
            }
            Block::Citation(c) => {
                self.out
                    .push_str("<aside class=\"citation\" id=\"citation-");
                escape(&mut self.out, &anchor(&unescape(c.label.node)));
                self.out.push_str("\">\n<span class=\"label\">[");
                escape(&mut self.out, &unescape(c.label.node));
                self.out.push_str("]</span>\n");
                self.blocks(&c.blocks, depth + 1);
                self.out.push_str("</aside>\n");
            }
            Block::Target(Target {
                name: Some(name),
                link: None,
            }) => {
                self.out.push_str("<span id=\"");
                escape(&mut self.out, &anchor(&unescape(name.node)));
                self.out.push_str("\"></span>\n");
            }
            Block::Directive(d) => self.directive(d, depth),
            Block::Transition => self.out.push_str("<hr />\n"),
            _ => {}
        }
    }

    fn list_items(&mut self, items: &[Spanned<ListItem<'a>>], depth: usize) {
        for item in items {
            self.out.push_str("<li>");
            self.blocks(&item.node.blocks, depth + 1);
            self.out.push_str("</li>\n");
        }
    }

    fn option(&mut self, option: &CommandOption<'a>) {
        self.out.push_str("<kbd>");
        escape(&mut self.out, option.name.node);
        if let Some(arg) = &option.argument {
            let between = &self.source[option.name.span.end as usize..arg.span.start as usize];
            escape(&mut self.out, between);
            self.out.push_str("<var>");
            escape(&mut self.out, arg.node);
            self.out.push_str("</var>");
        }
        self.out.push_str("</kbd>");
    }

    /// Nests deeper lines in their own line block, as docutils does.
    fn line_block(&mut self, lines: &[Spanned<LineBlockLine<'a>>]) {
        self.out.push_str("<div class=\"line-block\">\n");
        let least = lines.iter().map(|l| l.node.indent).min().unwrap_or(0);
        let mut k = 0;
        while k < lines.len() {
            if lines[k].node.indent > least {
                let end = (k..lines.len())
                    .find(|&m| lines[m].node.indent <= least)
                    .unwrap_or(lines.len());
                self.line_block(&lines[k..end]);
                k = end;
                continue;
            }
            self.out.push_str("<div class=\"line\">");
            if lines[k].node.content.is_empty() {
                self.out.push_str("<br />");
            } else {
                self.inlines(&lines[k].node.content);
            }
            self.out.push_str("</div>\n");
            k += 1;
        }
        self.out.push_str("</div>\n");
    }

    fn table(&mut self, table: &Table<'a>) {
        self.out.push_str("<table>\n");
        for (rows, section, tag) in [(&table.head, "thead", "th"), (&table.body, "tbody", "td")] {
            if rows.is_empty() {
                continue;
            }
            let _ = writeln!(self.out, "<{section}>");
            for row in rows {
                self.out.push_str("<tr>\n");
                for cell in &row.node.cells {
                    let _ = write!(self.out, "<{tag}");
                    if cell.node.columns > 1 {
                        let _ = write!(self.out, " colspan=\"{}\"", cell.node.columns);
                    }
                    if cell.node.rows > 1 {
                        let _ = write!(self.out, " rowspan=\"{}\"", cell.node.rows);
                    }
                    self.out.push('>');
                    for paragraph in &cell.node.paragraphs {
                        self.out.push_str("<p>");
                        for (k, line) in paragraph.iter().enumerate() {
                            if k > 0 {
                                self.out.push('\n');
                            }
                            self.inlines(&line.node);
                        }
                        self.out.push_str("</p>");
                    }
                    let _ = writeln!(self.out, "</{tag}>");
                }
                self.out.push_str("</tr>\n");
            }
            let _ = writeln!(self.out, "</{section}>");
        }
        self.out.push_str("</table>\n");
    }

    fn directive(&mut self, d: &Directive<'a>, depth: usize) {
        let body = d.body.as_ref().map_or("", |b| b.node);
        match d.name.node {
            "code" | "code-block" | "sourcecode" => {
                self.out.push_str("<pre><code");
                if let Some(lang) = d
                    .arguments
                    .as_ref()
                    .and_then(|a| a.node.split_whitespace().next())
                {
                    self.out.push_str(" class=\"language-");
                    escape(&mut self.out, lang);
                    self.out.push('"');
                }
                self.out.push('>');
                escape(&mut self.out, &dedent(body));
                self.out.push_str("</code></pre>\n");
            }
            name => {
                self.out.push_str("<div class=\"directive directive-");
                escape(&mut self.out, name);
                self.out.push_str("\">\n");
                if let Some(args) = &d.arguments {
                    self.out.push_str("<p class=\"directive-arguments\">");
                    self.inlines(&parse_inlines(args.node, args.span.start));
                    self.out.push_str("</p>\n");
                }
                let parsed = d
                    .body
                    .as_ref()
                    .and_then(|b| self.context.bodies.remove(&b.span.start));
                match parsed {
                    Some(blocks) if depth < MAX_DIRECTIVE_DEPTH => self.blocks(&blocks, depth + 1),
                    _ if depth < MAX_DIRECTIVE_DEPTH => self.blocks(&d.parse_body(), depth + 1),
                    _ if !body.is_empty() => {
                        self.out.push_str("<pre>");
                        escape(&mut self.out, &dedent(body));
                        self.out.push_str("</pre>\n");
                    }
                    _ => {}
                }
                self.out.push_str("</div>\n");
            }
        }
    }

    fn inlines(&mut self, inlines: &[Spanned<Inline<'a>>]) {
        for inline in inlines {
            self.inline(&inline.node);
        }
    }

    fn inline(&mut self, inline: &Inline<'a>) {
        match inline {
            Inline::Text(t) => escape(&mut self.out, &unescape(t)),
            Inline::Emphasis(t) => wrap(&mut self.out, "em", t),
            Inline::Strong(t) => wrap(&mut self.out, "strong", t),
            Inline::Literal(t) => {
                self.out.push_str("<code>");
                escape(&mut self.out, t);
                self.out.push_str("</code>");
            }
            Inline::Interpreted(t) => wrap(&mut self.out, "cite", t),
            Inline::Role { name, content } => match role_tag(name.node) {
                Some(tag) => wrap(&mut self.out, tag, content.node),
                None => {
                    self.out.push_str("<span class=\"role-");
                    escape(&mut self.out, name.node);
                    self.out.push_str("\">");
                    escape(&mut self.out, &unescape(content.node));
                    self.out.push_str("</span>");
                }
            },
            Inline::Reference {
                label,
                target,
                anonymous,
            } => {
                let label = unescape(label.node);
                let href = match target {
                    Some(t) => self.context.link_href(&embedded_link(t.node)),
                    None if *anonymous => self.next_anonymous(&label),
                    None => self.context.resolve(&label),
                };
                let text = match target {
                    Some(t) if label.is_empty() => unescape(t.node),
                    _ => label,
                };
                self.anchor_start(&href);
                escape(&mut self.out, &text);
                self.out.push_str("</a>");
            }
            Inline::FootnoteReference(label) => {
                let note = match *label {
                    "#" => {
                        self.auto_next += 1;
                        self.context.auto_notes.get(self.auto_next - 1).cloned()
                    }
                    "*" => {
                        self.symbol_next += 1;
                        self.context.symbol_notes.get(self.symbol_next - 1).cloned()
                    }
                    _ => self.context.note_labels.get(&normalize(label)).cloned(),
                };
                let note = note.unwrap_or_else(|| Note {
                    id: format!("footnote-{}", anchor(label)),
                    mark: label.to_string(),
                });
                self.out
                    .push_str("<a class=\"footnote-reference\" href=\"#");
                escape(&mut self.out, &note.id);
                self.out.push_str("\">[");
                escape(&mut self.out, &note.mark);
                self.out.push_str("]</a>");
            }
            Inline::CitationReference(label) => {
                let label = unescape(label);
                self.out
                    .push_str("<a class=\"citation-reference\" href=\"#citation-");
                escape(&mut self.out, &anchor(&label));
                self.out.push_str("\">[");
                escape(&mut self.out, &label);
                self.out.push_str("]</a>");
            }
            Inline::SubstitutionReference {
                name,
                reference,
                anonymous,
            } => {
                let text = unescape(name.node);
                if *reference {
                    let href = if *anonymous {
                        self.next_anonymous(&text)
                    } else {
                        self.context.resolve(&text)
                    };
                    self.anchor_start(&href);
                    self.substitution(&text);
                    self.out.push_str("</a>");
                } else {
                    self.substitution(&text);
                }
            }
            Inline::InlineTarget(name) => {
                let text = unescape(name);
                self.out.push_str("<span id=\"");
                escape(&mut self.out, &anchor(&text));
                self.out.push_str("\">");
                escape(&mut self.out, &text);
                self.out.push_str("</span>");
            }
            Inline::StandaloneLink(text) => {
                let text = unescape(text);
                let href = if text.contains('@') && !text.contains(':') {
                    format!("mailto:{text}")
                } else {
                    text.clone()
                };
                self.anchor_start(&href);
                escape(&mut self.out, &text);
                self.out.push_str("</a>");
            }
        }
    }

    fn anchor_start(&mut self, href: &str) {
        self.out.push_str("<a href=\"");
        escape(&mut self.out, href);
        self.out.push_str("\">");
    }

    /// The link of the next anonymous target, in document order; without
    /// one, an anchor made from `label`.
    fn next_anonymous(&mut self, label: &str) -> String {
        let link = self.context.anonymous.get(self.anonymous_next).cloned();
        self.anonymous_next += 1;
        match link {
            Some(link) => self.context.link_href(&link),
            None => format!("#{}", anchor(label)),
        }
    }

    /// Renders the definition of substitution `name`, or the name itself
    /// when it is undefined or its directive is not one restir knows.
    fn substitution(&mut self, name: &str) {
        let key = normalize_space(name);
        let directive = self
            .context
            .substitutions
            .get(&key)
            .or_else(|| {
                let lower = key.to_lowercase();
                self.context
                    .substitutions
                    .iter()
                    .find(|(k, _)| k.to_lowercase() == lower)
                    .map(|(_, d)| d)
            })
            .cloned();
        let Some(d) = directive.filter(|_| self.substitution_depth < MAX_INDIRECT) else {
            escape(&mut self.out, name);
            return;
        };
        let text = d.arguments.as_ref();
        match d.name.node {
            "replace" => {
                self.substitution_depth += 1;
                let content = text
                    .map(|a| parse_inlines(a.node, a.span.start))
                    .or_else(|| {
                        let body = d.body.as_ref()?;
                        let trimmed = body.node.trim_start();
                        let start = body.span.start + (body.node.len() - trimmed.len()) as u32;
                        Some(parse_inlines(trimmed.trim_end(), start))
                    })
                    .unwrap_or_default();
                self.inlines(&content);
                self.substitution_depth -= 1;
            }
            "unicode" => {
                let codes = text.map_or("", |a| a.node);
                escape(&mut self.out, &unicode_text(codes));
            }
            "image" => {
                let src: String = text.map_or("", |a| a.node).split_whitespace().collect();
                let alt = d
                    .options
                    .iter()
                    .find(|o| o.node.name.node == "alt")
                    .and_then(|o| o.node.value.as_ref())
                    .map_or_else(|| name.to_string(), |v| v.node.to_string());
                self.out.push_str("<img src=\"");
                escape(&mut self.out, &src);
                self.out.push_str("\" alt=\"");
                escape(&mut self.out, &alt);
                self.out.push_str("\" />");
            }
            _ => escape(&mut self.out, name),
        }
    }
}

/// The text of the `unicode` directive: character codes such as `U+2014`,
/// `0x2014`, `x2014`, `—`, or `&#x2014;`, and other words as they are.
/// A `..` starts a comment.
fn unicode_text(codes: &str) -> String {
    let codes = codes.split(" .. ").next().unwrap_or("");
    let mut out = String::new();
    for word in codes.split_whitespace() {
        let hex = word
            .strip_prefix("&#x")
            .and_then(|w| w.strip_suffix(';'))
            .or_else(|| {
                ["0x", "0X", "x", "X", "\\x", "U+", "u+", "\\u", "\\U"]
                    .iter()
                    .find_map(|p| word.strip_prefix(p))
            });
        let decoded = match hex {
            Some(h) => u32::from_str_radix(h, 16).ok(),
            None => word
                .strip_prefix("&#")
                .and_then(|w| w.strip_suffix(';'))
                .and_then(|d| d.parse().ok())
                .or_else(|| word.parse::<u32>().ok().filter(|_| word.len() > 1)),
        };
        match decoded.and_then(char::from_u32) {
            Some(c) => out.push(c),
            None => out.push_str(word),
        }
    }
    out
}

fn role_tag(name: &str) -> Option<&'static str> {
    Some(match name {
        "emphasis" => "em",
        "strong" => "strong",
        "literal" | "code" => "code",
        "sub" | "subscript" => "sub",
        "sup" | "superscript" => "sup",
        "title-reference" | "title" | "t" => "cite",
        _ => return None,
    })
}

fn wrap(out: &mut String, tag: &str, text: &str) {
    let _ = write!(out, "<{tag}>");
    escape(out, &unescape(text));
    let _ = write!(out, "</{tag}>");
}

/// The text of inline nodes without markup.
fn plain(inlines: &[Spanned<Inline<'_>>]) -> String {
    let mut out = String::new();
    for i in inlines {
        match &i.node {
            Inline::Text(t)
            | Inline::Emphasis(t)
            | Inline::Strong(t)
            | Inline::Interpreted(t)
            | Inline::InlineTarget(t)
            | Inline::StandaloneLink(t) => out.push_str(&unescape(t)),
            Inline::Literal(t) => out.push_str(t),
            Inline::Role { content, .. } => out.push_str(&unescape(content.node)),
            Inline::Reference { label, .. } => out.push_str(&unescape(label.node)),
            Inline::SubstitutionReference { name, .. } => out.push_str(&unescape(name.node)),
            Inline::FootnoteReference(_) | Inline::CitationReference(_) => {}
        }
    }
    out
}

/// Reference names match with case and whitespace runs ignored.
fn normalize(name: &str) -> String {
    normalize_space(name).to_lowercase()
}

fn normalize_space(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Id for a reference name: lowercased, whitespace runs replaced by `-`.
fn anchor(label: &str) -> String {
    label
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join("-")
}

fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

/// Resolves backslash escapes (`\x` -> `x`, backslash before whitespace ->
/// nothing) and collapses each line break plus the next line's indentation
/// into one `\n`.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(n) if n == '\r' || n == '\n' => skip_line_break(&mut chars),
                Some(n) if n.is_whitespace() => {}
                Some(n) => out.push(n),
                None => out.push('\\'),
            },
            '\r' | '\n' => {
                skip_line_break(&mut chars);
                out.push('\n');
            }
            _ => out.push(c),
        }
    }
    out
}

fn skip_line_break(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars
        .next_if(|&c| matches!(c, ' ' | '\t' | '\r' | '\n'))
        .is_some()
    {}
}

/// Expands tabs and removes the smallest indentation of the non-blank lines.
fn dedent(text: &str) -> String {
    let lines: Vec<String> = text
        .split('\n')
        .flat_map(|l| l.strip_suffix('\r').unwrap_or(l).split('\r'))
        .map(expand_tabs)
        .collect();
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| l.get(indent..).unwrap_or("").trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

fn expand_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut col = 0;
    for c in line.chars() {
        if c == '\t' {
            let next = (col / 8 + 1) * 8;
            out.extend(std::iter::repeat_n(' ', next - col));
            col = next;
        } else {
            out.push(c);
            col += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_rules() {
        assert_eq!(unescape(r"\*a\*"), "*a*");
        assert_eq!(unescape("a\\ b"), "ab");
        assert_eq!(unescape("a\\\n   b"), "ab");
        assert_eq!(unescape("a\r\n   b"), "a\nb");
        assert_eq!(unescape(r"a\\b"), r"a\b");
        assert_eq!(unescape("a\\"), "a\\");
    }

    #[test]
    fn dedent_expands_tabs() {
        assert_eq!(dedent("\tx\n\t  y\n\n"), "x\n  y\n\n");
        assert_eq!(dedent("    a\n  b"), "  a\nb");
        assert_eq!(dedent("  a\r\n  b\r  c"), "a\nb\nc");
    }

    #[test]
    fn unicode_codes() {
        assert_eq!(
            unicode_text("U+2014 0x41 &#x42; &#67; x44 word"),
            "\u{2014}ABCDword"
        );
        assert_eq!(unicode_text("U+41 .. comment"), "A");
    }

    #[test]
    fn symbols_repeat() {
        assert_eq!(symbol(0), "*");
        assert_eq!(symbol(10), "**");
    }
}
