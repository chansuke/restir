//! Zero-copy AST. Every `&'a str` is a subslice of the parsed source, and
//! every node carries the byte range it was parsed from.

/// Byte range `start..end` into the source text, with `start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    /// Offset of the first byte.
    pub start: u32,
    /// Offset one past the last byte.
    pub end: u32,
}

impl Span {
    /// Creates a span. `start` must not be greater than `end`.
    pub fn new(start: u32, end: u32) -> Self {
        debug_assert!(start <= end);
        Span { start, end }
    }

    /// The span as a `usize` range, for slicing the source.
    pub fn range(self) -> std::ops::Range<usize> {
        self.start as usize..self.end as usize
    }

    /// Length in bytes.
    pub fn len(self) -> u32 {
        self.end - self.start
    }

    /// Whether the span covers no bytes.
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// A node with the span of source it was parsed from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Spanned<T> {
    /// The node.
    pub node: T,
    /// Where the node is in the source.
    pub span: Span,
}

impl<T> Spanned<T> {
    /// Pairs a node with its span.
    pub fn new(node: T, span: Span) -> Self {
        Spanned { node, span }
    }
}

/// A run of inline nodes.
pub type Inlines<'a> = Vec<Spanned<Inline<'a>>>;
/// A sequence of block nodes.
pub type Blocks<'a> = Vec<Spanned<Block<'a>>>;

/// A parsed document, returned by [`parse`](crate::parse).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Document<'a> {
    /// The text that was parsed. All spans are offsets into it.
    pub source: &'a str,
    /// The top-level blocks, in source order.
    pub blocks: Blocks<'a>,
}

/// A block-level element.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Block<'a> {
    /// A section title. Sections are not nested; `level` gives the depth.
    Heading {
        /// Starts at 1 and follows the order in which title styles first
        /// appear in the document.
        level: u8,
        /// The adornment that marks this title.
        style: HeadingStyle,
        /// The title text.
        title: Inlines<'a>,
    },
    /// A paragraph. A trailing `::` is removed or reduced to `:`.
    Paragraph(Inlines<'a>),
    /// A list with `-`, `*`, or `+` markers.
    BulletList {
        /// The marker that all items share.
        marker: BulletMarker,
        /// The items, in order.
        items: Vec<Spanned<ListItem<'a>>>,
    },
    /// A list with markers such as `1.`, `a)`, `(iv)`, or `#.`.
    #[non_exhaustive]
    EnumeratedList {
        /// The first ordinal, or `None` for auto-numbered (`#.`) lists.
        start: Option<u32>,
        /// The items, in order.
        items: Vec<Spanned<ListItem<'a>>>,
        /// How the ordinals are written. Auto-numbered lists are `Arabic`.
        style: EnumStyle,
        /// The punctuation around each ordinal.
        delimiter: EnumDelimiter,
    },
    /// Terms, each followed by an indented definition.
    DefinitionList(Vec<Spanned<DefinitionItem<'a>>>),
    /// `:name: body` fields.
    FieldList(Vec<Spanned<Field<'a>>>),
    /// Command line options, each followed by a description.
    OptionList(Vec<Spanned<OptionItem<'a>>>),
    /// Lines that start with `|`, with their line breaks kept.
    LineBlock(Vec<Spanned<LineBlockLine<'a>>>),
    /// An interactive Python session that starts with `>>>`.
    DoctestBlock(&'a str),
    /// A grid table or a simple table.
    Table(Table<'a>),
    /// `.. [1] text`, `.. [#] text`, or `.. [*] text`.
    Footnote(Footnote<'a>),
    /// `.. [label] text`.
    Citation(Citation<'a>),
    /// `.. _name: link`, or an anonymous `.. __: link` or `__ link`.
    Target(Target<'a>),
    /// `.. |name| directive:: ...`.
    SubstitutionDefinition(SubstitutionDefinition<'a>),
    /// The `-- Author` line that ends a block quote. It is always the last
    /// block of a [`Block::BlockQuote`].
    Attribution(Inlines<'a>),
    /// The raw lines of a literal block after `::`. The slice starts at
    /// column 0 of the first line, so it keeps its indentation.
    LiteralBlock(&'a str),
    /// An indented block of nested elements.
    BlockQuote(Blocks<'a>),
    /// An explicit `.. name::` directive.
    Directive(Directive<'a>),
    /// A horizontal rule, written as a line of four or more punctuation
    /// characters.
    Transition,
    /// The raw text after `..` in a comment, or in an explicit markup block
    /// that restir does not support.
    Comment(&'a str),
}

/// How a section title is adorned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HeadingStyle {
    /// The ASCII punctuation character of the underline, such as `=`.
    pub adornment: char,
    /// Whether the title also has an overline.
    pub overline: bool,
}

/// The marker of a bullet list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BulletMarker {
    /// `-`
    Hyphen,
    /// `*`
    Asterisk,
    /// `+`
    Plus,
    /// `•` (U+2022)
    Bullet,
    /// `‣` (U+2023)
    TriangularBullet,
    /// `⁃` (U+2043)
    HyphenBullet,
}

impl BulletMarker {
    /// The marker character.
    pub fn as_char(self) -> char {
        match self {
            BulletMarker::Hyphen => '-',
            BulletMarker::Asterisk => '*',
            BulletMarker::Plus => '+',
            BulletMarker::Bullet => '\u{2022}',
            BulletMarker::TriangularBullet => '\u{2023}',
            BulletMarker::HyphenBullet => '\u{2043}',
        }
    }
}

/// How the ordinals of an enumerated list are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EnumStyle {
    /// `1`, `2`, `3`
    Arabic,
    /// `a`, `b`, `c`
    LowerAlpha,
    /// `A`, `B`, `C`
    UpperAlpha,
    /// `i`, `ii`, `iii`
    LowerRoman,
    /// `I`, `II`, `III`
    UpperRoman,
}

/// The punctuation around the ordinals of an enumerated list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EnumDelimiter {
    /// `1.`
    Period,
    /// `1)`
    RightParen,
    /// `(1)`
    Parens,
}

/// One term and its definition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DefinitionItem<'a> {
    /// The term, without its classifiers.
    pub term: Inlines<'a>,
    /// The parts after ` : ` on the term line.
    pub classifiers: Vec<Spanned<Inlines<'a>>>,
    /// The indented definition.
    pub definition: Blocks<'a>,
}

/// One field of a field list.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Field<'a> {
    /// The text between the colons.
    pub name: Inlines<'a>,
    /// The field body.
    pub body: Blocks<'a>,
}

/// One item of an option list.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OptionItem<'a> {
    /// The options, such as `-a` and `--all` in `-a, --all`.
    pub options: Vec<Spanned<CommandOption<'a>>>,
    /// The description.
    pub description: Blocks<'a>,
}

/// One option of an option list item, such as `--file=<path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CommandOption<'a> {
    /// The option itself, such as `-f`, `--file`, or `/V`.
    pub name: Spanned<&'a str>,
    /// The argument, such as `FILE` or `<path>`.
    pub argument: Option<Spanned<&'a str>>,
}

/// One line of a line block.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LineBlockLine<'a> {
    /// Spaces after `| ` beyond the first one. An empty line takes the
    /// indent of the line before it. Deeper lines nest under shallower ones.
    pub indent: u32,
    /// The text. It may continue on indented lines below the `|` line.
    pub content: Inlines<'a>,
}

/// A grid table or a simple table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Table<'a> {
    /// The width of each column, in display columns.
    pub widths: Vec<u32>,
    /// Header rows, above a `===` separator.
    pub head: Vec<Spanned<TableRow<'a>>>,
    /// Body rows.
    pub body: Vec<Spanned<TableRow<'a>>>,
}

/// One row of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TableRow<'a> {
    /// The cells that start in this row, left to right. A cell that spans
    /// several rows belongs to its first row only.
    pub cells: Vec<Spanned<TableCell<'a>>>,
}

/// One cell of a table.
///
/// The text of a cell is a rectangle in the source, not one contiguous
/// slice, so the span of a cell that covers several lines also covers the
/// text of the cells beside it. For the same reason a cell holds only
/// paragraphs of inline text; block markup such as lists is not parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TableCell<'a> {
    /// Number of rows the cell covers, at least 1.
    pub rows: u32,
    /// Number of columns the cell covers, at least 1.
    pub columns: u32,
    /// The cell's paragraphs. Each paragraph is a list of its lines, and
    /// each line is the inline content of that line.
    pub paragraphs: Vec<Vec<Spanned<Inlines<'a>>>>,
}

/// A footnote.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Footnote<'a> {
    /// The text between the brackets: a number, `#`, `#name`, or `*`.
    pub label: Spanned<&'a str>,
    /// The footnote text.
    pub blocks: Blocks<'a>,
}

/// A citation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Citation<'a> {
    /// The text between the brackets.
    pub label: Spanned<&'a str>,
    /// The citation text.
    pub blocks: Blocks<'a>,
}

/// A hyperlink target.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Target<'a> {
    /// The reference name, without backquotes. `None` for an anonymous
    /// target.
    pub name: Option<Spanned<&'a str>>,
    /// The raw link, which may continue on indented lines. A link that ends
    /// with `_` names another target. `None` for a target that points at
    /// the next element.
    pub link: Option<Spanned<&'a str>>,
}

/// A substitution definition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubstitutionDefinition<'a> {
    /// The text between the vertical bars.
    pub name: Spanned<&'a str>,
    /// The directive that gives the replacement, such as `replace` or
    /// `image`.
    pub directive: Directive<'a>,
}

/// One item of a bullet or enumerated list.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListItem<'a> {
    /// The item's content.
    pub blocks: Blocks<'a>,
}

/// A directive, kept generic. Its content is not interpreted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Directive<'a> {
    /// The name before `::`.
    pub name: Spanned<&'a str>,
    /// Text after `name::` plus continuation lines up to the first blank or
    /// option line. The first line is always arguments, even for directives
    /// such as `note` that docutils would treat as taking content there.
    pub arguments: Option<Spanned<&'a str>>,
    /// The `:name: value` lines after the arguments.
    pub options: Vec<Spanned<DirectiveOption<'a>>>,
    /// Raw content block, starting at column 0 of its first line. Parse it
    /// with [`Directive::parse_body`] when the directive's content is reST.
    pub body: Option<Spanned<&'a str>>,
}

/// One `:name: value` option of a directive.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DirectiveOption<'a> {
    /// The name between the colons.
    pub name: Spanned<&'a str>,
    /// Raw value; may span several indented lines.
    pub value: Option<Spanned<&'a str>>,
}

/// An inline element.
///
/// Inline markup in reST does not nest, so marked-up content is a plain
/// slice. Backslash escapes stay in the slice; renderers resolve them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Inline<'a> {
    /// Plain text.
    Text(&'a str),
    /// `*text*`
    Emphasis(&'a str),
    /// `**text**`
    Strong(&'a str),
    /// ``` ``text`` ```
    Literal(&'a str),
    /// `` :name:`content` `` or `` `content`:name: ``
    Role {
        /// The role name.
        name: Spanned<&'a str>,
        /// The text between the backquotes.
        content: Spanned<&'a str>,
    },
    /// `` `text` `` with no explicit role.
    Interpreted(&'a str),
    /// `` `label <url>`_ ``, `` `label`_ ``, or `name_`; trailing `__` marks
    /// anonymous.
    Reference {
        /// The link text.
        label: Spanned<&'a str>,
        /// The text between `<` and `>`, when given.
        target: Option<Spanned<&'a str>>,
        /// Whether the reference ends with `__`.
        anonymous: bool,
    },
    /// `[1]_`, `[#]_`, `[#name]_`, or `[*]_`; holds the text between the
    /// brackets.
    FootnoteReference(&'a str),
    /// `[label]_`; holds the text between the brackets.
    CitationReference(&'a str),
    /// `|name|`, or `|name|_` and `|name|__` that also link to a target.
    SubstitutionReference {
        /// The text between the vertical bars.
        name: Spanned<&'a str>,
        /// Whether `_` or `__` follows.
        reference: bool,
        /// Whether `__` follows.
        anonymous: bool,
    },
    /// `` _`name` ``, a target defined inline; holds the name.
    InlineTarget(&'a str),
    /// A URL or email address written as plain text, such as
    /// `https://example.com`.
    StandaloneLink(&'a str),
}
