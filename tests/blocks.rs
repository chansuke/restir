//! Block constructs, driven through `restir::parse`. Expected outlines come
//! from the reST rules: `H` heading, `P` paragraph, `UL`/`OL` lists with
//! items separated by `;`, `Q` block quote, `LIT` literal block, `D`
//! directive, `C` comment, `HR` transition.

mod common;

use common::{blocks_outline, outline, parse_checked};
use restir::*;

fn out(src: &str) -> Vec<String> {
    outline(src)
}

#[test]
fn empty_input() {
    assert!(out("").is_empty());
    assert!(out("\n\n  \n").is_empty());
}

#[test]
fn paragraphs_are_separated_by_blank_lines() {
    assert_eq!(out("a\nb\n\nc"), [r#"P["a\nb"]"#, r#"P["c"]"#]);
}

#[test]
fn heading_levels_follow_first_appearance() {
    let src = "=====\nTitle\n=====\n\nSub\n===\n\nOther\n-----\n\nSub2\n====\n";
    assert_eq!(
        out(src),
        [
            r#"H1["Title"]"#,
            r#"H2["Sub"]"#,
            r#"H3["Other"]"#,
            r#"H2["Sub2"]"#
        ]
    );
    let doc = parse_checked(src);
    let styles: Vec<_> = doc
        .blocks
        .iter()
        .map(|b| match b.node {
            Block::Heading { style, .. } => (style.adornment, style.overline),
            _ => panic!("expected headings"),
        })
        .collect();
    assert_eq!(
        styles,
        [('=', true), ('=', false), ('-', false), ('=', false)]
    );
}

#[test]
fn heading_spans_cover_adornments() {
    let src = "Title\n=====\n\ntext\n\n===\nTop\n===\n";
    let doc = parse_checked(src);
    assert_eq!(doc.blocks[0].span, Span::new(0, 11));
    assert_eq!(doc.blocks[1].span, Span::new(13, 17));
    assert_eq!(&src[doc.blocks[2].span.range()], "===\nTop\n===");
}

#[test]
fn short_underline_is_paragraph() {
    assert_eq!(out("Title\n===\n"), [r#"P["Title\n==="]"#]);
    // Display width, as docutils counts: three wide chars take six columns.
    assert_eq!(out("見出し\n===\n"), [r#"P["見出し\n==="]"#]);
    assert_eq!(out("見出し\n======\n"), [r#"H1["見出し"]"#]);
    assert_eq!(
        out("日本語タイトル\n===\n"),
        [r#"P["日本語タイトル\n==="]"#]
    );
}

#[test]
fn title_detection_only_on_first_two_lines() {
    assert_eq!(
        out("line one\nline two\n========\n"),
        [r#"P["line one\nline two\n========"]"#]
    );
    // An underline of four or more characters makes a title even when it
    // is shorter than the title; docutils only warns.
    assert_eq!(
        out("Title\n=====\nparagraph right after\n=====\n"),
        [r#"H1["Title"]"#, r#"H1["paragraph right after"]"#]
    );
}

#[test]
fn overline_title_may_be_inset_and_shorter() {
    assert_eq!(
        out("======\n  Inset title\n======\n\ntext"),
        [r#"H1["Inset title"]"#, r#"P["text"]"#]
    );
}

#[test]
fn overline_without_matching_underline() {
    assert_eq!(
        out("=====\nTitle\n-----\n"),
        [r#"P["=====\nTitle\n-----"]"#]
    );
    assert_eq!(out("=====\nTitle\n"), [r#"P["=====\nTitle"]"#]);
}

#[test]
fn headings_only_at_top_level() {
    assert_eq!(
        out("  ======\n  Inset\n  ======\n"),
        [r#"Q(P["======\n  Inset\n  ======"])"#]
    );
    assert_eq!(out("- Title\n  =====\n"), [r#"UL-(P["Title\n  ====="])"#]);
    assert_eq!(out("  ----\n"), [r#"Q(P["----"])"#]);
}

#[test]
fn transitions() {
    assert_eq!(
        out("para\n\n-----\n\npara"),
        [r#"P["para"]"#, "HR", r#"P["para"]"#]
    );
    assert_eq!(out("----\n\ntext"), ["HR", r#"P["text"]"#]);
    assert_eq!(out("text\n\n****"), [r#"P["text"]"#, "HR"]);
    // Too short.
    assert_eq!(out("a\n\n---\n"), [r#"P["a"]"#, r#"P["---"]"#]);
}

#[test]
fn literal_marker_variants() {
    assert_eq!(
        out("Para::\n\n    code\n\n    more\n\nafter"),
        [
            r#"P["Para:"]"#,
            r#"LIT"    code\n\n    more""#,
            r#"P["after"]"#
        ]
    );
    assert_eq!(
        out("Para ::\n\n  code\n"),
        [r#"P["Para"]"#, r#"LIT"  code""#]
    );
    assert_eq!(out("::\n\n  code\n"), [r#"LIT"  code""#]);
}

#[test]
fn literal_marker_without_block() {
    assert_eq!(out("Para::"), [r#"P["Para:"]"#]);
    assert_eq!(out("Para ::\n\nnext"), [r#"P["Para"]"#, r#"P["next"]"#]);
    assert!(out("::").is_empty());
    // A line followed by a deeper line is a definition list term; the lone
    // marker produces nothing, so the definition is empty.
    assert_eq!(out("x\n  ::"), [r#"DL("x" => )"#]);
}

#[test]
fn literal_block_extent() {
    // No blank line before, and ended by a dedent without a blank line. A
    // one-line paragraph would be a definition list term instead.
    assert_eq!(
        out("w\nx::\n  a\nb"),
        [r#"P["w\nx:"]"#, r#"LIT"  a""#, r#"P["b"]"#]
    );
    assert_eq!(out("x::\n  a\nb"), [r#"DL("x::" => P["a"])"#, r#"P["b"]"#]);
    let src = "x::\n\n   a\n\n  b\n\n\ny";
    let doc = parse_checked(src);
    assert_eq!(&src[doc.blocks[1].span.range()], "   a\n\n  b");
    assert_eq!(doc.blocks[1].span.start, 5);
}

#[test]
fn block_quote_without_blank_lines() {
    assert_eq!(
        out("para\nmore\n  quote\nback\n"),
        [r#"P["para\nmore"]"#, r#"Q(P["quote"])"#, r#"P["back"]"#]
    );
    // After a single line, the deeper line makes a definition list.
    assert_eq!(
        out("para\n  quote\nback\n"),
        [r#"DL("para" => P["quote"])"#, r#"P["back"]"#]
    );
}

#[test]
fn block_quote_dedent_below_its_base() {
    assert_eq!(
        out("    four\n  two\nzero\n"),
        [r#"Q(Q(P["four"]), P["two"])"#, r#"P["zero"]"#]
    );
}

#[test]
fn bullet_lists_split_on_marker_change() {
    assert_eq!(
        out("- a\n- b\n\n  b2\n* c\n+ d\n"),
        [
            r#"UL-(P["a"]; P["b"], P["b2"])"#,
            r#"UL*(P["c"])"#,
            r#"UL+(P["d"])"#
        ]
    );
}

#[test]
fn bullet_item_with_empty_first_line() {
    assert_eq!(out("-\n  e\n"), [r#"UL-(P["e"])"#]);
    assert_eq!(out("-\n"), ["UL-()"]);
}

#[test]
fn list_continuation_at_odd_indent() {
    // The item body is indented to the first line's text column (docutils
    // `get_first_known_indented`). A deeper line under the first line makes
    // it a definition list term.
    assert_eq!(
        out("- item\n    deeper\n  back\n- next\n   odd\n"),
        [r#"UL-(DL("item" => P["deeper"]), P["back"]; DL("next" => P["odd"]))"#]
    );
    // A line shallower than the text column but deeper than the marker ends
    // the list and starts a block quote, as docutils does.
    assert_eq!(out("-   a\n  b\n"), [r#"UL-(P["a"])"#, r#"Q(P["b"])"#]);
    assert_eq!(out("1.  a\n   b\n"), [r#"OL1(P["a"])"#, r#"Q(P["b"])"#]);
}

#[test]
fn list_ends_at_unindented_text() {
    assert_eq!(out("- a\nb\n"), [r#"UL-(P["a"])"#, r#"P["b"]"#]);
}

#[test]
fn nested_lists() {
    assert_eq!(
        out("- - a\n  - b\n- c"),
        [r#"UL-(UL-(P["a"]; P["b"]); P["c"])"#]
    );
}

#[test]
fn bullet_list_spans() {
    let src = "- a\n\n  b\n- c\n";
    let doc = parse_checked(src);
    let Block::BulletList { items, .. } = &doc.blocks[0].node else {
        panic!("expected list");
    };
    assert_eq!(doc.blocks[0].span, Span::new(0, 12));
    assert_eq!(items[0].span, Span::new(0, 8));
    assert_eq!(items[1].span, Span::new(9, 12));
    assert_eq!(items[0].node.blocks[0].span, Span::new(2, 3));
}

#[test]
fn enumerated_lists() {
    assert_eq!(out("1. one\n2. two\n"), [r#"OL1(P["one"]; P["two"])"#]);
    assert_eq!(out("3. x\n4. y\n"), [r#"OL3(P["x"]; P["y"])"#]);
    assert_eq!(out("#. a\n#. b\n"), [r#"OL#(P["a"]; P["b"])"#]);
    assert_eq!(
        out("9. a\n   continued\n10. b\n"),
        [r#"OL9(P["a\n   continued"]; P["b"])"#]
    );
}

#[test]
fn enumerated_lists_require_sequence() {
    // Expected trees come from docutils 0.23. An explicit ordinal may be
    // followed by `#.`, but `#.` may not be followed by an explicit one.
    assert_eq!(out("1. a\n\n3. b\n"), [r#"OL1(P["a"])"#, r#"OL3(P["b"])"#]);
    assert_eq!(out("1. a\n\n#. b\n"), [r#"OL1(P["a"]; P["b"])"#]);
    assert_eq!(
        out("1. a\n2. b\n#. c\n"),
        [r#"OL1(P["a"]; P["b"]; P["c"])"#]
    );
    assert_eq!(out("#. a\n\n2. b\n"), [r#"OL#(P["a"])"#, r#"OL2(P["b"])"#]);
    // Without a blank line, a non-successor makes the line before it text.
    assert_eq!(out("1. a\n3. b\n"), [r#"P["1. a\n3. b"]"#]);
    assert_eq!(
        out("#. a\n#. b\n3. c\n"),
        [r#"OL#(P["a"])"#, r##"P["#. b\n3. c"]"##]
    );
}

#[test]
fn enumerator_followed_by_text_is_paragraph() {
    assert_eq!(
        out("2026. was a year\nand more\n"),
        [r#"P["2026. was a year\nand more"]"#]
    );
    assert_eq!(out("1. Intro\n========\n"), [r#"H1["1. Intro"]"#]);
    // An enumerator alone on its line is an empty item.
    assert_eq!(out("1.\n"), ["OL1()"]);
}

#[test]
fn directive_with_arguments_options_and_body() {
    let src = ".. code-block:: rust\n   :linenos:\n   :caption: Example\n      continued\n\n   fn main() {}\n     indented\n";
    assert_eq!(
        out(src),
        [
            r#"Dcode-block[Some("rust")]{linenos=None,caption=Some("Example\n      continued")}(Some("   fn main() {}\n     indented"))"#
        ]
    );
}

#[test]
fn directive_argument_lines_and_body_without_blank() {
    // Arguments continue until an option line; a non-option line after the
    // options starts the body.
    let src = ".. figure:: a.png\n   more args\n   :alt: x\n   not an option\n\n   caption\n";
    assert_eq!(
        out(src),
        [
            r#"Dfigure[Some("a.png\n   more args")]{alt=Some("x")}(Some("   not an option\n\n   caption"))"#
        ]
    );
}

#[test]
fn directive_without_arguments_or_body() {
    assert_eq!(out(".. contents::"), ["Dcontents[None]{}(None)"]);
    assert_eq!(
        out(".. image::\n   :alt: hi\n"),
        [r#"Dimage[None]{alt=Some("hi")}(None)"#]
    );
}

#[test]
fn directive_first_line_is_arguments() {
    assert_eq!(
        out(".. note:: This is\n   a note\n"),
        [r#"Dnote[Some("This is\n   a note")]{}(None)"#]
    );
}

#[test]
fn directive_parse_body_keeps_absolute_spans() {
    let src = "intro\n\n.. note::\n\n   Hello *world*.\n\n   - a\n   - b\n\n   .. warning:: inner\n\n      deep\n";
    let doc = parse_checked(src);
    let Block::Directive(d) = &doc.blocks[1].node else {
        panic!("expected directive");
    };
    let body = d.parse_body();
    assert_eq!(
        blocks_outline(&body),
        r#"P["Hello " em"world" "."], UL-(P["a"]; P["b"]), Dwarning[Some("inner")]{}(Some("      deep"))"#
    );
    assert_eq!(&src[body[0].span.range()], "Hello *world*.");
    let Block::Directive(inner) = &body[2].node else {
        panic!("expected nested directive");
    };
    let deep = inner.parse_body();
    assert_eq!(blocks_outline(&deep), r#"P["deep"]"#);
    assert_eq!(&src[deep[0].span.range()], "deep");
}

#[test]
fn comments() {
    let src = ".. a comment\n   continues\n\n..\n\n   quoted\n\n..\n   text\n.. _target: http://x\n.. [1] note\n.. |s| image:: x\n.. foo bar:: x\n.. -x:: y\n.. a::b\n";
    assert_eq!(
        out(src),
        [
            r#"C"a comment\n   continues""#,
            r#"C"""#,
            r#"Q(P["quoted"])"#,
            r#"C"text""#,
            r#"TGT[Some("target")->Some("http://x")]"#,
            r#"FN[1](P["note"])"#,
            r#"SUB[s]Dimage[Some("x")]{}(None)"#,
            r#"C"foo bar:: x""#,
            r#"C"-x:: y""#,
            r#"C"a::b""#,
        ]
    );
}

#[test]
fn ellipsis_is_not_explicit_markup() {
    assert_eq!(out("...\n"), [r#"P["..."]"#]);
}

#[test]
fn crlf_input() {
    let src = "Title\r\n=====\r\n\r\nPara one\r\nline two\r\n\r\n- a\r\n  b\r\n\r\n.. note:: x\r\n\r\n   body\r\n";
    assert_eq!(
        out(src),
        [
            r#"H1["Title"]"#,
            r#"P["Para one\r\nline two"]"#,
            r#"UL-(P["a\r\n  b"])"#,
            r#"Dnote[Some("x")]{}(Some("   body"))"#,
        ]
    );
}

#[test]
fn tabs_expand_to_multiples_of_eight() {
    assert_eq!(
        out("\tquoted\n\n::\n\n\tcode\n\t  more\n\n-\tx\n\ty\n"),
        [
            r#"Q(P["quoted"])"#,
            r#"LIT"\tcode\n\t  more""#,
            r#"UL-(P["x\n\ty"])"#
        ]
    );
    // Eight spaces and one tab are the same indent.
    assert_eq!(out("        a\n\tb\n"), [r#"Q(P["a\n\tb"])"#]);
}

#[test]
fn japanese_text() {
    assert_eq!(
        out("日本語の段落です。\n二行目。\n\n見出し\n======\n"),
        [r#"P["日本語の段落です。\n二行目。"]"#, r#"H1["見出し"]"#]
    );
}

// The expected structures below were checked against docutils 0.23
// (`docutils --writer=pseudoxml`). Paragraph text keeps the indentation of
// its continuation lines, because it is a slice of the source.

#[test]
fn definition_lists() {
    assert_eq!(
        out("term 1\n    Definition 1.\n\nterm 2\n    Definition 2, paragraph 1.\n\n    Definition 2, paragraph 2.\n"),
        [r#"DL("term 1" => P["Definition 1."]; "term 2" => P["Definition 2, paragraph 1."], P["Definition 2, paragraph 2."])"#]
    );
    assert_eq!(
        out("term : classifier one : classifier two\n    Definition\n"),
        [r#"DL("term" : "classifier one" : "classifier two" => P["Definition"])"#]
    );
    // Markup after a classifier belongs to it.
    assert_eq!(
        out("*em* term : cls *x*\n    Def\n"),
        [r#"DL(em"em" " term" : "cls " em"x" => P["Def"])"#]
    );
    assert_eq!(
        out("term\n   def\ntext after\n"),
        [r#"DL("term" => P["def"])"#, r#"P["text after"]"#]
    );
}

#[test]
fn field_lists() {
    assert_eq!(
        out(":Author: Me\n:Version: 1.0 of\n   2026\n:Empty:\n\n:Long: First line\n\n   Second para.\ntext\n"),
        [
            r#"FL("Author" => P["Me"]; "Version" => P["1.0 of\n   2026"]; "Empty" => ; "Long" => P["First line"], P["Second para."])"#,
            r#"P["text"]"#
        ]
    );
    assert_eq!(
        out(":a\\: b: c\n:*em*: d\n"),
        [r#"FL("a\\: b" => P["c"]; em"em" => P["d"])"#]
    );
    assert_eq!(
        out("- :a: b\n  :c: d\n"),
        [r#"UL-(FL("a" => P["b"]; "c" => P["d"]))"#]
    );
    // A role at the start of a line is not a field.
    assert_eq!(out(":sub:`x` y\n"), [r#"P[role:sub"x" " y"]"#]);
}

#[test]
fn option_lists() {
    let src = "-a         Output all.\n-c arg     Output just arg.\n--long     Output all day long.\n\n--an-even-longer-option\n           The description can also start on the next line.\n\n-2, --two  This option has two variants.\n\n-f FILE, --file=FILE  These two options are synonyms.\n\n/V         A VMS/DOS-style option.\n";
    assert_eq!(
        out(src),
        [concat!(
            r#"OPT(-a => P["Output all."]; -c=arg => P["Output just arg."]; "#,
            r#"--long => P["Output all day long."]; "#,
            r#"--an-even-longer-option => P["The description can also start on the next line."]; "#,
            r#"-2,--two => P["This option has two variants."]; "#,
            r#"-f=FILE,--file=FILE => P["These two options are synonyms."]; "#,
            r#"/V => P["A VMS/DOS-style option."])"#
        )]
    );
    // Without a description the marker is text.
    assert_eq!(out("-a b\nmore\n"), [r#"P["-a b\nmore"]"#]);
    // A description that parses to nothing is still a description.
    assert_eq!(out("-1  ::\n"), ["OPT(-1 => )"]);
}

#[test]
fn line_blocks() {
    assert_eq!(
        out("| Lend us a couple of bucks to buy\n|    the Grid and a bit of\n| land.\n|\n| Another line\n  continued here\n"),
        [r#"LB(0:"Lend us a couple of bucks to buy"; 3:"the Grid and a bit of"; 0:"land."; 0:; 0:"Another line\n  continued here")"#]
    );
    assert_eq!(out("| a\n\n| b\n"), [r#"LB(0:"a")"#, r#"LB(0:"b")"#]);
}

#[test]
fn doctest_blocks() {
    assert_eq!(
        out(">>> print('hi')\nhi\n\nafter\n"),
        [r#"DOC">>> print('hi')\nhi""#, r#"P["after"]"#]
    );
}

#[test]
fn quoted_literal_blocks() {
    assert_eq!(
        out("Para::\n\n> quoted\n> lines\n\nafter\n"),
        [
            r#"P["Para:"]"#,
            r#"LIT"> quoted\n> lines""#,
            r#"P["after"]"#
        ]
    );
    // A line with another first character ends the block.
    assert_eq!(
        out("Para::\n\n> a\n* b\n"),
        [r#"P["Para:"]"#, r#"LIT"> a""#, r#"UL*(P["b"])"#]
    );
}

#[test]
fn enumerated_list_styles() {
    assert_eq!(
        out("a. one\nb. two\n"),
        [r#"OL1:LowerAlpha:Period(P["one"]; P["two"])"#]
    );
    assert_eq!(
        out("i. one\nii. two\niii. three\n"),
        [r#"OL1:LowerRoman:Period(P["one"]; P["two"]; P["three"])"#]
    );
    assert_eq!(
        out("A) one\nB) two\n"),
        [r#"OL1:UpperAlpha:RightParen(P["one"]; P["two"])"#]
    );
    assert_eq!(
        out("(1) one\n(2) two\n"),
        [r#"OL1:Arabic:Parens(P["one"]; P["two"])"#]
    );
    // `i` after `h` continues the alphabetic list.
    assert_eq!(
        out("h. one\ni. two\n"),
        [r#"OL8:LowerAlpha:Period(P["one"]; P["two"])"#]
    );
    assert_eq!(out("1. one\na. two\n"), [r#"P["1. one\na. two"]"#]);
}

#[test]
fn unicode_bullets() {
    assert_eq!(
        out("\u{2022} one\n\u{2022} two\n\n\u{2023} three\n\n\u{2043} four\n"),
        [
            r#"UL•(P["one"]; P["two"])"#,
            r#"UL‣(P["three"])"#,
            r#"UL⁃(P["four"])"#
        ]
    );
}

#[test]
fn block_quote_attributions() {
    assert_eq!(
        out("Para\n\n    Quote text.\n\n    -- Sam Author\n\n    Next quote.\n"),
        [
            r#"P["Para"]"#,
            r#"Q(P["Quote text."], ATTR["Sam Author"])"#,
            r#"Q(P["Next quote."])"#
        ]
    );
    assert_eq!(
        out("x\n\n    Quote.\n\n    --- An Author,\n        continued\n"),
        [
            r#"P["x"]"#,
            r#"Q(P["Quote."], ATTR["An Author,\n        continued"])"#
        ]
    );
    assert_eq!(
        out("x\n\n    Quote.\n\n    \u{2014} Author\n"),
        [r#"P["x"]"#, r#"Q(P["Quote."], ATTR["Author"])"#]
    );
}

#[test]
fn grid_tables() {
    let src = "\
+------------------------+------------+----------+----------+
| Header row, column 1   | Header 2   | Header 3 | Header 4 |
| (header rows optional) |            |          |          |
+========================+============+==========+==========+
| body row 1, column 1   | column 2   | column 3 | column 4 |
+------------------------+------------+----------+----------+
| body row 2             | Cells may span columns.          |
+------------------------+------------+---------------------+
| body row 3             | Cells may  | - Table cells       |
+------------------------+ span rows. | - contain           |
| body row 4             |            | - body elements.    |
+------------------------+------------+---------------------+
";
    assert_eq!(
        out(src),
        [concat!(
            r#"T[24, 12, 10, 10]([{"Header row, column 1" / "(header rows optional)"} {"Header 2"} {"Header 3"} {"Header 4"}] || "#,
            r#"[{"body row 1, column 1"} {"column 2"} {"column 3"} {"column 4"}]"#,
            r#"[{"body row 2"} 1x3{"Cells may span columns."}]"#,
            r#"[{"body row 3"} 2x1{"Cells may" / "span rows."} 2x2{"- Table cells" / "- contain" / "- body elements."}]"#,
            r#"[{"body row 4"}])"#
        )]
    );
    // Wide characters take two columns.
    assert_eq!(
        out("+--------+------+\n| 日本語 | abc  |\n+--------+------+\n| 表     | 二行 |\n|        | 目   |\n+--------+------+\n"),
        [r#"T[8, 6]( || [{"日本語"} {"abc"}][{"表"} {"二行" / "目"}])"#]
    );
    assert_eq!(
        out("+-------+\n| a     |\n|       |\n| b     |\n+-------+\n"),
        [r#"T[7]( || [{"a" | "b"}])"#]
    );
    // A malformed table (docutils reports an error) stays text.
    assert_eq!(
        out("+-----+-----+\n| a   | b\n+-----+-----+\n"),
        [r#"P["+-----+-----+\n| a   | b\n+-----+-----+"]"#]
    );
}

#[test]
fn simple_tables() {
    let src = "\
=====  =====  ======
   Inputs     Output
------------  ------
  A      B    A or B
=====  =====  ======
False  False  False
True   True   True
=====  =====  ======
";
    assert_eq!(
        out(src),
        [concat!(
            r#"T[5, 5, 6]([1x2{"Inputs"} {"Output"}][{"A"} {"B"} {"A or B"}] || "#,
            r#"[{"False"} {"False"} {"False"}][{"True"} {"True"} {"True"}])"#
        )]
    );
    // The last column grows to its longest line, as in docutils.
    assert_eq!(
        out("=====  =====\ncol 1  col 2\n=====  =====\n1      Row one.\n2      Row two,\n       second line.\n=====  =====\n"),
        [concat!(
            r#"T[5, 12]([{"col 1"} {"col 2"}] || "#,
            r#"[{"1"} {"Row one."}][{"2"} {"Row two," / "second line."}])"#
        )]
    );
    // The last column grows to fit its text.
    assert_eq!(
        out("==  ==\na   b long text here\nc   d\n==  ==\n"),
        [r#"T[2, 16]( || [{"a"} {"b long text here"}][{"c"} {"d"}])"#]
    );
    // Text in a column margin is an error in docutils; it stays text.
    assert_eq!(
        out("===  ===\na  x b\n===  ===\n"),
        [r#"P["===  ===\na  x b\n===  ==="]"#]
    );
}

#[test]
fn table_cell_spans_point_at_their_text() {
    let src = "+---+-----+\n| a | bcd |\n| e |     |\n+---+-----+\n";
    let doc = parse_checked(src);
    let Block::Table(table) = &doc.blocks[0].node else {
        panic!("expected a table");
    };
    let cells = &table.body[0].node.cells;
    let line = &cells[1].node.paragraphs[0][0];
    assert_eq!(&src[line.span.range()], "bcd");
    // A cell over two lines covers the text of its neighbours too.
    assert_eq!(&src[cells[0].span.range()], " a | bcd |\n| e ");
}

#[test]
fn footnotes_and_citations() {
    assert_eq!(
        out(".. [1] Manual.\n.. [#] Auto.\n.. [#note] Named\n   auto, continued.\n.. [*] Symbol.\n.. [CIT2002] A citation.\n"),
        [
            r#"FN[1](P["Manual."])"#,
            r#"FN[#](P["Auto."])"#,
            r#"FN[#note](P["Named\n   auto, continued."])"#,
            r#"FN[*](P["Symbol."])"#,
            r#"CIT[CIT2002](P["A citation."])"#,
        ]
    );
}

#[test]
fn hyperlink_targets() {
    let src = ".. _Python: https://www.python.org/\n.. _`with: colon`: http://x\n.. _internal:\n.. __: http://anon\n__ http://anon2\n.. _multi: http://example.com/\n   long/path\n.. _indirect: Python_\n.. _spaced :  http://s\n";
    assert_eq!(
        out(src),
        [
            r#"TGT[Some("Python")->Some("https://www.python.org/")]"#,
            r#"TGT[Some("with: colon")->Some("http://x")]"#,
            r#"TGT[Some("internal")->None]"#,
            r#"TGT[None->Some("http://anon")]"#,
            r#"TGT[None->Some("http://anon2")]"#,
            r#"TGT[Some("multi")->Some("http://example.com/\n   long/path")]"#,
            r#"TGT[Some("indirect")->Some("Python_")]"#,
            r#"TGT[Some("spaced")->Some("http://s")]"#,
        ]
    );
}

#[test]
fn substitution_definitions() {
    assert_eq!(
        out(".. |name| replace:: replacement *text*\n.. |img| image:: a.png\n   :alt: alt\n.. |bad| not a directive\n"),
        [
            r#"SUB[name]Dreplace[Some("replacement *text*")]{}(None)"#,
            r#"SUB[img]Dimage[Some("a.png")]{alt=Some("alt")}(None)"#,
            r#"C"|bad| not a directive""#,
        ]
    );
}

#[test]
fn directive_name_may_have_a_space_before_colons() {
    assert_eq!(out(".. note :: text\n"), [r#"Dnote[Some("text")]{}(None)"#]);
}
