# restir

[![crates.io](https://img.shields.io/crates/v/restir.svg)](https://crates.io/crates/restir)
[![docs.rs](https://img.shields.io/docsrs/restir)](https://docs.rs/restir)
[![CI](https://github.com/chansuke/restir/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/chansuke/restir/actions/workflows/ci.yml)
[![MSRV](https://img.shields.io/crates/msrv/restir)](https://crates.io/crates/restir)
[![License](https://img.shields.io/crates/l/restir)](https://github.com/chansuke/restir/blob/main/LICENSE)

restir is a reStructuredText parser for Rust. It has no dependencies and does not copy the input. Every text node in the tree is a `&str` slice of your source, and every node carries a `Span` with `u32` byte offsets into it.

## Usage

```rust
let source = "Hello\n=====\n\nSome *emphasis* and ``code``.\n";
let doc = restir::parse(source);

let html = restir::render_html(&doc);
assert_eq!(
	html,
	"<h1 id=\"hello\">Hello</h1>\n<p>Some <em>emphasis</em> and <code>code</code>.</p>\n"
);

// Each block knows where it came from.
let first = &doc.blocks[0];
assert_eq!(&source[first.span.range()], "Hello\n=====");
```

`parse` never panics on malformed markup. Markup that does not close, such as `*text`, stays plain text. Input of 4 GiB or more does not fit in `u32` offsets, so `parse` panics on it. Use `try_parse` if your input size is not under your control.

## Supported syntax

restir covers the block syntax of the reStructuredText specification. This includes section titles, paragraphs, bullet lists, and enumerated lists with numbers, letters, or Roman numerals. It also covers definition lists, field lists, option lists, line blocks, literal blocks (indented or quoted), doctest blocks, block quotes with attributions, grid tables, simple tables, transitions, footnotes, citations, hyperlink targets, substitution definitions, comments, and directives. Heading levels follow the order in which each title style first appears in the document, as in docutils.

Inline syntax covers `*emphasis*`, `**strong**`, ``` ``literal`` ```, roles such as ``:sub:`2` `` or `` `2`:sub: ``, interpreted text, and hyperlink references such as `` `Rust <https://www.rust-lang.org>`_ `` or `Rust_`. It also covers footnote and citation references, substitution references, inline targets, and URLs and email addresses in plain text. Inline markup follows the docutils recognition rules, so `2*3*4` stays plain text.

A directive keeps its name, arguments, options, and body. The body is a raw slice of the source. Call `Directive::parse_body` to parse it as reStructuredText. The spans in the result still point into the original source.

`render_html` resolves references the way docutils does. Named and anonymous targets, section titles, and inline targets become links. Auto-numbered footnotes get their numbers, and `replace`, `unicode`, and `image` substitutions are expanded.

## Differences from docutils

Sections are not nested. A heading is a block like any other, with a `level` field. restir treats text on the first line of a directive as arguments. docutils treats it as content for directives that take no arguments, such as `note`.

A table cell holds only paragraphs, because the text of a cell is not one contiguous slice of the source. Block markup inside a cell, such as a bullet list, stays text. A table that docutils reports as malformed becomes a paragraph.

restir does not report errors. Markup that docutils rejects with a warning or an error stays text. The HTML renderer does not filter link URLs, so do not render untrusted input without sanitizing the output.

## Verification

Run the unit and integration tests with `cargo test`. Every test parse also checks that each span matches its slice of the source.

The exhaustive test parses and renders every string up to 7 characters over 18 characters that the parser treats as special. Run it with this command.

```sh
RESTIR_EXHAUSTIVE_LEN=7 cargo test --release --test exhaustive -- --ignored
```

Tables and footnotes need longer input than the exhaustive test reaches. The robustness tests parse every prefix and every one-character edit of a corpus that contains them.

The Kani proofs in `src/proofs.rs` check the functions that compute byte offsets: list enumerators, link targets, title underlines, tab stops, and role names. Install [Kani](https://model-checking.github.io/kani/) and run `cargo kani`.

CI runs all of these on each push to `main`, with stable Rust and with Rust 1.82, the minimum supported version.

## Contributing

This repository does not accept pull requests. You can report a bug by opening an issue.

## License

restir is released under the MIT License. See the `LICENSE` file.
