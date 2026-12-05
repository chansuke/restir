//! No input panics, and the span invariants hold on every prefix of the
//! corpus (and every substring of its small documents).

mod common;

use common::{check_document, CORPUS};
use restir::{parse, render_html};

fn parse_render_check(src: &str) {
    let result = std::panic::catch_unwind(|| {
        let doc = parse(src);
        check_document(&doc);
        render_html(&doc);
    });
    if result.is_err() {
        panic!("failed on {src:?}");
    }
}

fn boundaries(src: &str) -> Vec<usize> {
    let mut b: Vec<usize> = src.char_indices().map(|(i, _)| i).collect();
    b.push(src.len());
    b
}

#[test]
fn every_prefix_of_the_corpus() {
    for doc in CORPUS {
        for end in boundaries(doc) {
            parse_render_check(&doc[..end]);
        }
    }
}

#[test]
fn every_substring_of_small_documents() {
    for doc in CORPUS.iter().filter(|d| d.len() <= 120) {
        let b = boundaries(doc);
        for (n, &start) in b.iter().enumerate() {
            for &end in &b[n..] {
                parse_render_check(&doc[start..end]);
            }
        }
    }
}

/// Every document one edit away from a corpus document: each character
/// replaced by, or preceded by, one of a few structural characters, or
/// removed. Tables and footnotes are too long to reach by exhaustive
/// enumeration, so this checks their broken forms.
#[test]
fn every_single_edit_of_the_corpus() {
    const EDITS: &[char] = &[' ', '\n', '|', '+', '-', '=', ':', '`', '_', '[', ']', '日'];
    for doc in CORPUS.iter().filter(|d| d.len() <= 200) {
        let b = boundaries(doc);
        for (n, &at) in b.iter().enumerate() {
            let next = b.get(n + 1).copied();
            for &c in EDITS {
                let inserted = format!("{}{c}{}", &doc[..at], &doc[at..]);
                parse_render_check(&inserted);
                if let Some(next) = next {
                    let replaced = format!("{}{c}{}", &doc[..at], &doc[next..]);
                    parse_render_check(&replaced);
                }
            }
            if let Some(next) = next {
                parse_render_check(&format!("{}{}", &doc[..at], &doc[next..]));
            }
        }
    }
}

/// Inputs that would take quadratic time if a scan restarted at every
/// position finish quickly.
#[test]
fn long_inputs_stay_linear() {
    let cases = [
        "[".repeat(20000),
        "-a".repeat(20000),
        "a:/".repeat(20000),
        "x-".repeat(20000) + "@",
        "|a ".repeat(20000),
        "_`a ".repeat(20000),
        "+-".repeat(10000) + "+",
        format!("+{}+\n", "-+".repeat(3000)) + &format!("|{}|\n", " |".repeat(3000)).repeat(3),
        "=  ".repeat(5000) + "\n" + &"a\n".repeat(5000),
        ": a\n".repeat(5000),
        "| x\n".repeat(20000),
    ];
    for src in &cases {
        let start = std::time::Instant::now();
        parse_render_check(src);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "slow on {:?}",
            &src[..src.len().min(20)]
        );
    }
}

#[test]
fn deep_nesting_does_not_overflow() {
    parse_render_check(&format!("{}x", "- ".repeat(5000)));
    let stairs: String = (0..3000).map(|i| format!("{}x\n", " ".repeat(i))).collect();
    parse_render_check(&stairs);
    let directives: String = (0..200)
        .map(|i| format!("{}.. note::\n\n", "   ".repeat(i)))
        .collect();
    parse_render_check(&directives);
}
