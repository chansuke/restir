//! Grid and simple tables, ported from docutils' `tableparser`. Tables are
//! laid out in display columns: wide characters take two columns, so a
//! table aligned in an editor parses as docutils parses it.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::block::{Line, TAB_WIDTH};
use crate::width::char_width;

/// Byte ranges are offsets into the text being parsed.
pub(crate) struct TableData {
    pub(crate) widths: Vec<u32>,
    /// The first `head_rows` rows are header rows.
    pub(crate) head_rows: usize,
    pub(crate) rows: Vec<RowData>,
}

pub(crate) struct RowData {
    pub(crate) span: (usize, usize),
    pub(crate) cells: Vec<CellData>,
}

pub(crate) struct CellData {
    pub(crate) rows: u32,
    pub(crate) columns: u32,
    pub(crate) span: (usize, usize),
    /// Paragraphs of trimmed, non-empty line segments.
    pub(crate) paragraphs: Vec<Vec<(usize, usize)>>,
}

/// Stands for the second column of a wide character.
const PAD: char = '\0';

/// One table line as display columns, starting at the table's indent.
struct Row<'a> {
    line: Line<'a>,
    chars: Vec<char>,
    /// Byte offset of each column.
    bytes: Vec<usize>,
}

impl<'a> Row<'a> {
    fn new(line: Line<'a>, indent: usize) -> Self {
        let mut chars = Vec::new();
        let mut bytes = Vec::new();
        let text_end = line.end() - line.start;
        for (at, c) in line.raw[..text_end].char_indices() {
            let byte = line.start + at;
            if c == '\t' {
                let next = (chars.len() / TAB_WIDTH + 1) * TAB_WIDTH;
                while chars.len() < next {
                    chars.push(' ');
                    bytes.push(byte);
                }
                continue;
            }
            match char_width(c) {
                0 => {}
                width => {
                    chars.push(c);
                    bytes.push(byte);
                    if width == 2 {
                        chars.push(PAD);
                        bytes.push(byte + c.len_utf8());
                    }
                }
            }
        }
        let skip = indent.min(chars.len());
        chars.drain(..skip);
        bytes.drain(..skip);
        Row { line, chars, bytes }
    }

    fn at(&self, col: usize) -> char {
        self.chars.get(col).copied().unwrap_or(' ')
    }

    /// Byte offset of column `col`, or the end of the text past it.
    fn byte(&self, col: usize) -> usize {
        self.bytes.get(col).copied().unwrap_or(self.line.end())
    }

    fn blank_between(&self, from: usize, to: usize) -> bool {
        (from..to.min(self.chars.len())).all(|c| self.at(c) == ' ')
    }

    /// Whether the row, from column 0, is `first` followed by only the
    /// characters in `rest`.
    fn is_rule(&self, first: char, rest: &[char]) -> bool {
        self.chars.first() == Some(&first) && self.chars.iter().all(|c| rest.contains(c))
    }

    /// The trimmed byte range of columns `from..to`, if not blank.
    fn segment(&self, from: usize, to: usize) -> Option<(usize, usize)> {
        let (s, e) = (self.byte(from), self.byte(to));
        if s >= e {
            return None;
        }
        let raw = &self.line.raw[s - self.line.start..e - self.line.start];
        let trimmed = raw.trim_start();
        let s = s + (raw.len() - trimmed.len());
        let trimmed = trimmed.trim_end();
        (!trimmed.is_empty()).then(|| (s, s + trimmed.len()))
    }
}

/// Groups the non-empty segments of `rows` in columns `from..to` into
/// paragraphs separated by empty ones.
fn paragraphs(rows: &[Row<'_>], from: usize, to: usize) -> Vec<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    let mut current = Vec::new();
    for row in rows {
        match row.segment(from, to) {
            Some(seg) => current.push(seg),
            None if !current.is_empty() => out.push(std::mem::take(&mut current)),
            None => {}
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn width(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// `+-...-+`: a grid table border.
fn is_grid_border(row: &Row<'_>) -> bool {
    let c = &row.chars;
    c.len() >= 5
        && c.starts_with(&['+', '-'])
        && c.ends_with(&['-', '+'])
        && row.is_rule('+', &['-', '+'])
}

/// The grid table whose top border is `lines[i]`, and the index after it.
pub(crate) fn grid(lines: &[Line<'_>], i: usize) -> Option<(TableData, usize)> {
    let indent = lines[i].indent;
    let n = (i..lines.len())
        .find(|&k| lines[k].blank || lines[k].indent != indent)
        .unwrap_or(lines.len());
    let mut rows: Vec<Row<'_>> = lines[i..n].iter().map(|&l| Row::new(l, indent)).collect();
    if let Some(k) = rows.iter().position(|r| !matches!(r.at(0), '+' | '|')) {
        rows.truncate(k);
    }
    if !rows.last().is_some_and(is_grid_border) {
        let k = (2..rows.len().saturating_sub(1))
            .rev()
            .find(|&k| is_grid_border(&rows[k]))?;
        rows.truncate(k + 1);
    }
    let width = rows[0].chars.len();
    if rows
        .iter()
        .any(|r| r.chars.len() != width || !matches!(r.chars.last(), Some('+' | '|')))
    {
        return None;
    }

    let mut head_sep = None;
    for (k, row) in rows.iter_mut().enumerate() {
        let c = &row.chars;
        if c.len() >= 5
            && c.starts_with(&['+', '='])
            && c.ends_with(&['=', '+'])
            && row.is_rule('+', &['=', '+'])
        {
            if head_sep.is_some() {
                return None;
            }
            head_sep = Some(k);
            for ch in row.chars.iter_mut() {
                if *ch == '=' {
                    *ch = '-';
                }
            }
        }
    }
    if head_sep.is_some_and(|k| k == 0 || k == rows.len() - 1) {
        return None;
    }

    let grid = GridParser::new(&rows).parse()?;
    let data = grid.into_data(&rows, lines, i, head_sep)?;
    Some((data, i + rows.len()))
}

/// A cell traced out by its corners: top and bottom row, left and right
/// column.
#[derive(Clone, Copy)]
struct GridCell {
    top: usize,
    left: usize,
    bottom: usize,
    right: usize,
}

struct GridParser<'r, 'a> {
    rows: &'r [Row<'a>],
    bottom: usize,
    right: usize,
    /// For each text column, the last row seen so far, plus one.
    done: Vec<usize>,
    cells: Vec<GridCell>,
    rowseps: Vec<usize>,
    colseps: Vec<usize>,
}

impl<'r, 'a> GridParser<'r, 'a> {
    fn new(rows: &'r [Row<'a>]) -> Self {
        let width = rows[0].chars.len();
        GridParser {
            rows,
            bottom: rows.len() - 1,
            right: width - 1,
            done: vec![0; width],
            cells: Vec::new(),
            rowseps: vec![0],
            colseps: vec![0],
        }
    }

    fn at(&self, row: usize, col: usize) -> char {
        self.rows[row].at(col)
    }

    /// Traces cells from a queue of top-left corners, as docutils does.
    fn parse(mut self) -> Option<Self> {
        // docutils keeps a sorted list and takes the first corner; a min-heap
        // yields the same order without quadratic work on large tables.
        let mut corners = BinaryHeap::from([Reverse((0usize, 0usize))]);
        while let Some(Reverse((top, left))) = corners.pop() {
            if top == self.bottom || left == self.right || top < self.done[left] {
                continue;
            }
            let Some((bottom, right, rowseps, colseps)) = self.scan_right(top, left) else {
                continue;
            };
            self.rowseps.extend(rowseps);
            self.colseps.extend(colseps);
            for col in left..right {
                if self.done[col] != top {
                    return None;
                }
                self.done[col] = bottom;
            }
            self.cells.push(GridCell {
                top,
                left,
                bottom,
                right,
            });
            corners.push(Reverse((top, right)));
            corners.push(Reverse((bottom, left)));
        }
        (0..self.right)
            .all(|col| self.done[col] == self.bottom)
            .then_some(self)
    }

    fn scan_right(
        &self,
        top: usize,
        left: usize,
    ) -> Option<(usize, usize, Vec<usize>, Vec<usize>)> {
        let mut colseps = Vec::new();
        for i in left + 1..=self.right {
            match self.at(top, i) {
                '+' => {
                    colseps.push(i);
                    if let Some((bottom, rowseps, more)) = self.scan_down(top, left, i) {
                        colseps.extend(more);
                        return Some((bottom, i, rowseps, colseps));
                    }
                }
                '-' => {}
                _ => return None,
            }
        }
        None
    }

    fn scan_down(
        &self,
        top: usize,
        left: usize,
        right: usize,
    ) -> Option<(usize, Vec<usize>, Vec<usize>)> {
        let mut rowseps = Vec::new();
        for i in top + 1..=self.bottom {
            match self.at(i, right) {
                '+' => {
                    rowseps.push(i);
                    if let Some((more, colseps)) = self.scan_left(top, left, i, right) {
                        rowseps.extend(more);
                        return Some((i, rowseps, colseps));
                    }
                }
                '|' => {}
                _ => return None,
            }
        }
        None
    }

    fn scan_left(
        &self,
        top: usize,
        left: usize,
        bottom: usize,
        right: usize,
    ) -> Option<(Vec<usize>, Vec<usize>)> {
        let mut colseps = Vec::new();
        for i in (left + 1..right).rev() {
            match self.at(bottom, i) {
                '+' => colseps.push(i),
                '-' => {}
                _ => return None,
            }
        }
        if self.at(bottom, left) != '+' {
            return None;
        }
        let mut rowseps = Vec::new();
        for i in (top + 1..bottom).rev() {
            match self.at(i, left) {
                '+' => rowseps.push(i),
                '|' => {}
                _ => return None,
            }
        }
        Some((rowseps, colseps))
    }

    fn into_data(
        mut self,
        rows: &[Row<'_>],
        lines: &[Line<'_>],
        first: usize,
        head_sep: Option<usize>,
    ) -> Option<TableData> {
        self.rowseps.sort_unstable();
        self.rowseps.dedup();
        self.colseps.sort_unstable();
        self.colseps.dedup();
        let (rowseps, colseps) = (&self.rowseps, &self.colseps);
        if rowseps.len() < 2 || colseps.len() < 2 {
            return None;
        }
        let row_index = |sep: usize| rowseps.binary_search(&sep).ok();
        let col_index = |sep: usize| colseps.binary_search(&sep).ok();
        let widths = colseps.windows(2).map(|w| width(w[1] - w[0] - 1)).collect();

        let n_rows = rowseps.len() - 1;
        let mut used = vec![vec![false; colseps.len() - 1]; n_rows];
        let mut out_rows: Vec<RowData> = rowseps
            .windows(2)
            .map(|w| {
                let first_line = lines[first + w[0] + 1];
                let last_line = lines[first + (w[1] - 1).max(w[0] + 1)];
                RowData {
                    span: (first_line.content, last_line.end()),
                    cells: Vec::new(),
                }
            })
            .collect();
        let mut cells = self.cells.clone();
        cells.sort_by_key(|c| (c.top, c.left));
        for c in cells {
            let (r0, r1) = (row_index(c.top)?, row_index(c.bottom)?);
            let (c0, c1) = (col_index(c.left)?, col_index(c.right)?);
            for row in used.iter_mut().take(r1).skip(r0) {
                for slot in row.iter_mut().take(c1).skip(c0) {
                    if *slot {
                        return None;
                    }
                    *slot = true;
                }
            }
            let content = &rows[c.top + 1..c.bottom];
            let span = match (content.first(), content.last()) {
                (Some(a), Some(b)) => (a.byte(c.left + 1), b.byte(c.right)),
                _ => (rows[c.top].byte(c.left + 1), rows[c.top].byte(c.right)),
            };
            out_rows[r0].cells.push(CellData {
                rows: width(r1 - r0),
                columns: width(c1 - c0),
                span,
                paragraphs: paragraphs(content, c.left + 1, c.right),
            });
        }
        if used.iter().flatten().any(|&u| !u) {
            return None;
        }
        let head_rows = head_sep.map_or(Some(0), row_index)?;
        Some(TableData {
            widths,
            head_rows,
            rows: out_rows,
        })
    }
}

/// `=+[ =]*`: a simple table border.
fn is_simple_border(row: &Row<'_>) -> bool {
    row.is_rule('=', &['=', ' '])
}

/// `-[ -]*`: a simple table column span underline.
fn is_span_line(row: &Row<'_>) -> bool {
    row.is_rule('-', &['-', ' '])
}

/// The simple table whose top border is `lines[i]`, and the index after it.
pub(crate) fn simple(lines: &[Line<'_>], i: usize) -> Option<(TableData, usize)> {
    let indent = lines[i].indent;
    let top_len = lines[i].text.len();
    let mut found = 0;
    let mut end = None;
    for k in i + 1..lines.len() {
        let l = lines[k];
        let border = !l.blank
            && l.indent == indent
            && l.text.starts_with('=')
            && l.text.bytes().all(|c| c == b'=' || c == b' ');
        if border {
            if l.text.len() != top_len {
                return None;
            }
            found += 1;
            if found == 2 || k == lines.len() - 1 || lines[k + 1].blank {
                end = Some(k);
                break;
            }
        }
    }
    let end = end?;
    let mut rows: Vec<Row<'_>> = lines[i..=end]
        .iter()
        .map(|&l| Row::new(l, indent))
        .collect();
    let last = rows.len() - 1;
    for k in [0, last] {
        for ch in rows[k].chars.iter_mut() {
            if *ch == '=' {
                *ch = '-';
            }
        }
    }
    let mut head_sep = None;
    for (k, row) in rows.iter_mut().enumerate().take(last).skip(1) {
        if is_simple_border(row) {
            if head_sep.is_some() {
                return None;
            }
            head_sep = Some(k);
            for ch in row.chars.iter_mut() {
                if *ch == '=' {
                    *ch = '-';
                }
            }
        }
    }
    let data = SimpleParser::new(&rows)?.parse(head_sep)?;
    Some((data, end + 1))
}

struct SimpleParser<'r, 'a> {
    rows: &'r [Row<'a>],
    columns: Vec<(usize, usize)>,
    border_end: usize,
    table: Vec<SimpleRow>,
}

/// A parsed row of a simple table.
struct SimpleRow {
    /// Its lines, `rows[from..to]`.
    from: usize,
    to: usize,
    /// The column span underline that ends it, if any.
    span_line: Option<usize>,
    /// Each cell's column range and the number of columns it covers.
    cells: Vec<((usize, usize), u32)>,
}

impl<'r, 'a> SimpleParser<'r, 'a> {
    fn new(rows: &'r [Row<'a>]) -> Option<Self> {
        let columns = Self::column_runs(&rows[0]);
        let border_end = columns.last()?.1;
        Some(SimpleParser {
            rows,
            columns,
            border_end,
            table: Vec::new(),
        })
    }

    /// The `-` runs of a span line, as column ranges.
    fn column_runs(row: &Row<'_>) -> Vec<(usize, usize)> {
        let c = &row.chars;
        let mut cols = Vec::new();
        let mut k = 0;
        while let Some(begin) = (k..c.len()).find(|&j| c[j] == '-') {
            let end = (begin..c.len()).find(|&j| c[j] == ' ').unwrap_or(c.len());
            cols.push((begin, end));
            k = end;
        }
        cols
    }

    fn span_columns(&self, row: &Row<'_>) -> Option<Vec<(usize, usize)>> {
        let mut cols = Self::column_runs(row);
        let last = cols.last_mut()?;
        if last.1 != self.border_end {
            return None;
        }
        last.1 = self.columns.last()?.1;
        Some(cols)
    }

    fn parse(mut self, head_sep: Option<usize>) -> Option<TableData> {
        let (first_start, first_end) = self.columns[0];
        let mut start = 1;
        let mut text_found = false;
        for offset in 1..self.rows.len() {
            let row = &self.rows[offset];
            if is_span_line(row) {
                self.parse_row(start, offset, Some(offset))?;
                start = offset + 1;
                text_found = false;
            } else if !row.blank_between(first_start, first_end) {
                if text_found && offset != start {
                    self.parse_row(start, offset, None)?;
                }
                start = offset;
                text_found = true;
            } else if !text_found {
                start = offset + 1;
            }
        }
        let widths = self.columns.iter().map(|&(s, e)| width(e - s)).collect();
        let first_body = head_sep.map_or(0, |sep| {
            self.table.iter().position(|r| r.from > sep).unwrap_or(0)
        });
        let rows = self.rows;
        let table = self
            .table
            .into_iter()
            .map(|row| {
                let SimpleRow {
                    from,
                    to,
                    span_line,
                    cells,
                } = row;
                let lines = &rows[from..to];
                let non_blank: Vec<&Row<'_>> = lines.iter().filter(|r| !r.line.blank).collect();
                let span = match (non_blank.first(), non_blank.last()) {
                    (Some(a), Some(b)) => (a.line.content, b.line.end()),
                    _ => {
                        let l = rows[span_line.unwrap_or(from.min(rows.len() - 1))].line;
                        (l.content, l.end())
                    }
                };
                let cells = cells
                    .into_iter()
                    .map(|((s, e), columns)| {
                        let cell_span = match (non_blank.first(), non_blank.last()) {
                            (Some(a), Some(b)) => (a.byte(s), b.byte(e).max(a.byte(s))),
                            _ => span,
                        };
                        CellData {
                            rows: 1,
                            columns,
                            span: cell_span,
                            paragraphs: paragraphs(lines, s, e),
                        }
                    })
                    .collect();
                RowData { span, cells }
            })
            .collect();
        Some(TableData {
            widths,
            head_rows: first_body,
            rows: table,
        })
    }

    /// Parses `rows[from..to]` as one table row, with the columns of the
    /// span line `span` or of the table.
    fn parse_row(&mut self, from: usize, to: usize, span: Option<usize>) -> Option<()> {
        if from == to && span.is_none() {
            return Some(());
        }
        let mut columns = match span {
            Some(k) => self.span_columns(&self.rows[k])?,
            None => self.columns.clone(),
        };
        self.check_columns(from, to, &mut columns)?;
        let mut cells = Vec::new();
        let mut ci = 0;
        for &(s, e) in &columns {
            if self.columns.get(ci)?.0 != s {
                return None;
            }
            let mut count = 1;
            while self.columns.get(ci)?.1 != e {
                ci += 1;
                count += 1;
            }
            cells.push(((s, e), count));
            ci += 1;
        }
        self.table.push(SimpleRow {
            from,
            to,
            span_line: span,
            cells,
        });
        Some(())
    }

    /// Rejects text between columns and lets the last column grow to fit
    /// its text.
    fn check_columns(
        &mut self,
        from: usize,
        to: usize,
        columns: &mut [(usize, usize)],
    ) -> Option<()> {
        let last = columns.len() - 1;
        for i in 0..columns.len() {
            let (start, end) = columns[i];
            let next_start = columns.get(i + 1).map_or(usize::MAX, |c| c.0);
            for row in &self.rows[from..to] {
                if i == last && !row.blank_between(end, usize::MAX) {
                    let text_end = (start..row.chars.len())
                        .rev()
                        .find(|&c| row.at(c) != ' ')
                        .map_or(start, |c| c + 1);
                    let (main_start, main_end) = *self.columns.last()?;
                    columns[i] = (start, main_end.max(text_end));
                    if text_end > main_end {
                        *self.columns.last_mut()? = (main_start, text_end);
                    }
                } else if !row.blank_between(end, next_start) {
                    return None;
                }
            }
        }
        Some(())
    }
}
