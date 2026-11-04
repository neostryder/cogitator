//! Layered document reading: several local models read the same page or region, and the readings are merged by
//! agreement. This module holds the parts that need no model (the effort levels, the plausibility check, the merge),
//! so they are testable without an engine. The gateway runs the models and calls into here.

use serde::Serialize;
use serde_json::{Value, json};

/// How much work a caller wants spent on a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// The small vision model alone; a second reader only runs when its reply fails the plausibility check.
    Fast,
    /// The small model first, then the careful reader when the check fails.
    Balanced,
    /// Every reader on every region, merged by agreement.
    Thorough,
}

impl Effort {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "fast" => Some(Self::Fast),
            "balanced" | "" => Some(Self::Balanced),
            "thorough" => Some(Self::Thorough),
            _ => None,
        }
    }
}

/// What a region is, which decides how it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Page,
    Text,
    Table,
    Figure,
}

impl Kind {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "page" | "" => Some(Self::Page),
            "text" => Some(Self::Text),
            "table" => Some(Self::Table),
            "figure" => Some(Self::Figure),
            _ => None,
        }
    }
}

/// One reader's output for a region.
#[derive(Debug, Clone)]
pub struct Reading {
    pub reader: String,
    pub text: String,
}

/// A line the readers did not all agree on.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Disagreement {
    /// 1-based line in the merged text.
    pub line: usize,
    /// What the merged text says on that line.
    pub kept: String,
    /// What the other readers said, with the reader's name.
    pub alternatives: Vec<Alternative>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Alternative {
    pub reader: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Merged {
    pub text: String,
    /// 0.0 to 1.0: how much of the merged text the readers agree on. One reader alone is capped at 0.6.
    pub confidence: f64,
    pub disagreements: Vec<Disagreement>,
    /// Which readers contributed.
    pub readers: Vec<String>,
}

/// Brings one reader's reply to the shape the merge compares: HTML tables (some OCR models answer in them) become Markdown
/// tables, line breaks inside a cell become spaces, and heading marks and bold marks are dropped.
pub fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = find_tag(rest, "<table") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let end = find_tag(after, "</table>").map_or(after.len(), |e| e + "</table>".len());
        out.push('\n');
        out.push_str(&html_table(&after[..end]));
        out.push('\n');
        rest = &after[end..];
    }
    out.push_str(rest);
    let lines: Vec<String> = out
        .lines()
        .map(|l| {
            let t = l.trim_end();
            let t = if t.trim_start().starts_with('#') { t.trim_start().trim_start_matches('#').trim_start() } else { t };
            t.replace("**", "")
        })
        .collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined.trim().to_string()
}

/// Byte position of an ASCII tag name in `text`, ignoring case.
fn find_tag(text: &str, tag: &str) -> Option<usize> {
    text.to_ascii_lowercase().find(tag)
}

fn html_table(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut at = 0;
    while let Some(r) = lower[at..].find("<tr") {
        let row_start = at + r;
        let row_end = lower[row_start..].find("</tr>").map_or(lower.len(), |e| row_start + e);
        let row = &html[row_start..row_end];
        let row_lower = &lower[row_start..row_end];
        let mut cells = Vec::new();
        let mut c = 0;
        while let Some(i) = next_cell(row_lower, c) {
            let open_end = row_lower[i..].find('>').map_or(row_lower.len(), |g| i + g + 1);
            let close = ["</td>", "</th>"].iter().filter_map(|t| row_lower[open_end..].find(t)).min().map_or(row_lower.len(), |e| open_end + e);
            cells.push(strip_tags(&row[open_end..close]));
            c = close;
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
        at = row_end;
    }
    let mut lines = Vec::new();
    for (i, cells) in rows.iter().enumerate() {
        lines.push(format!("| {} |", cells.join(" | ")));
        if i == 0 {
            lines.push(format!("|{}", "---|".repeat(cells.len())));
        }
    }
    lines.join("\n")
}

fn next_cell(row_lower: &str, from: usize) -> Option<usize> {
    let td = row_lower[from..].find("<td");
    let th = row_lower[from..].find("<th");
    td.into_iter().chain(th).min().map(|i| from + i)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
}

/// Whether one reader's reply is plausible for the kind of region: not empty, and a table has several rows of a steady width.
/// A cheap test that decides whether a second reader is needed; it never judges accuracy.
pub fn plausible(kind: Kind, text: &str) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() || text.trim().chars().count() < 3 {
        return false;
    }
    if kind == Kind::Table {
        let rows: Vec<usize> = lines.iter().filter(|l| l.starts_with('|')).map(|l| l.matches('|').count()).collect();
        // A header, a rule and at least one data row, all the same width.
        if rows.len() < 3 || rows.iter().any(|w| *w != rows[0]) {
            return false;
        }
    }
    true
}

fn normalize(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut space = false;
    for c in line.trim().chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.extend(c.to_lowercase());
    }
    // `| a | b |` and `|a|b|` are the same table row.
    out.replace(" | ", "|").replace("| ", "|").replace(" |", "|")
}

/// A table rule line (`|---|---|`) carries no reading.
fn is_rule(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// 1.0 for identical text, falling with the edit distance relative to the longer string.
fn similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 1.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    1.0 - prev[b.len()] as f64 / longest as f64
}

/// Two normalized lines count as the same reading when they agree on every character.
const SAME: f64 = 0.999;
/// A line that is at least this close, but not identical, is the same line read differently.
const NEAR: f64 = 0.45;

fn content_lines(text: &str) -> Vec<String> {
    text.lines().filter(|l| !l.trim().is_empty() && !is_rule(l)).map(|l| l.trim().to_string()).collect()
}

/// The closest line of `others` to `line`, with its similarity.
fn nearest<'a>(line: &str, others: &'a [(String, String)]) -> Option<(&'a str, f64)> {
    others.iter().map(|(raw, norm)| (raw.as_str(), similarity(line, norm))).max_by(|a, b| a.1.total_cmp(&b.1))
}

/// Merges the readings of one region. The first reading is the lead (the reader the caller trusts most); every other
/// reader votes on each of its lines. A line the others agree on among themselves and that differs from the lead is
/// replaced by their reading, and every line the readers did not all agree on is reported.
pub fn merge(readings: &[Reading]) -> Merged {
    let usable: Vec<&Reading> = readings.iter().filter(|r| !r.text.trim().is_empty()).collect();
    let readers: Vec<String> = usable.iter().map(|r| r.reader.clone()).collect();
    let Some(lead) = usable.first() else {
        return Merged { text: String::new(), confidence: 0.0, disagreements: Vec::new(), readers };
    };
    if usable.len() == 1 {
        return Merged { text: lead.text.trim().to_string(), confidence: 0.6, disagreements: Vec::new(), readers };
    }
    let lead_lines = content_lines(&lead.text);
    let others: Vec<(&str, Vec<(String, String)>)> = usable[1..]
        .iter()
        .map(|r| (r.reader.as_str(), content_lines(&r.text).into_iter().map(|raw| { let n = normalize(&raw); (raw, n) }).collect()))
        .collect();
    let mut kept: Vec<String> = Vec::with_capacity(lead_lines.len());
    let mut disagreements = Vec::new();
    let mut agreed = 0.0;
    for line in &lead_lines {
        let norm = normalize(line);
        let votes: Vec<(&str, Option<(&str, f64)>)> = others.iter().map(|(name, lines)| (*name, nearest(&norm, lines))).collect();
        let same = votes.iter().filter(|(_, v)| v.is_some_and(|(_, s)| s >= SAME)).count();
        if same == votes.len() {
            agreed += 1.0;
            kept.push(line.clone());
            continue;
        }
        // The other readers may agree with each other against the lead (a majority of three or more).
        let rivals: Vec<(&str, &str)> = votes.iter().filter_map(|(name, v)| v.filter(|(_, s)| *s >= NEAR && *s < SAME).map(|(raw, _)| (*name, raw))).collect();
        let majority = (rivals.len() >= 2 && same == 0)
            .then(|| rivals.iter().find(|(_, a)| rivals.iter().filter(|(_, b)| similarity(&normalize(a), &normalize(b)) >= SAME).count() >= 2))
            .flatten()
            .map(|(_, raw)| (*raw).to_string());
        let (text, share) = match &majority {
            Some(raw) => (raw.clone(), rivals.len() as f64 / (votes.len() as f64 + 1.0)),
            None => (line.clone(), (same as f64 + 1.0) / (votes.len() as f64 + 1.0)),
        };
        agreed += share;
        let alternatives: Vec<Alternative> = if majority.is_some() {
            std::iter::once(Alternative { reader: lead.reader.clone(), text: line.clone() }).collect()
        } else {
            votes
                .iter()
                .filter_map(|(name, v)| v.filter(|(_, s)| *s >= NEAR && *s < SAME).map(|(raw, _)| Alternative { reader: (*name).to_string(), text: raw.to_string() }))
                .collect()
        };
        kept.push(text.clone());
        disagreements.push(Disagreement { line: kept.len(), kept: text, alternatives });
    }
    // Lines only another reader saw are not added: they are reported so the caller can look.
    let seen: Vec<String> = lead_lines.iter().map(|l| normalize(l)).collect();
    for (name, lines) in &others {
        for (raw, norm) in lines {
            if seen.iter().all(|s| similarity(s, norm) < NEAR) {
                disagreements.push(Disagreement { line: 0, kept: String::new(), alternatives: vec![Alternative { reader: (*name).to_string(), text: raw.clone() }] });
            }
        }
    }
    let total = lead_lines.len().max(1) as f64;
    // Only the lead's lines count toward confidence; a line the others alone saw lowers it slightly.
    let extra = disagreements.iter().filter(|d| d.line == 0).count() as f64;
    let confidence = (agreed / (total + extra)).clamp(0.0, 1.0);
    let text = rebuild(&lead.text, &lead_lines, &kept);
    Merged { text, confidence: (confidence * 1000.0).round() / 1000.0, disagreements, readers }
}

/// The lead's text with replaced lines swapped in and its layout (blank lines, table rules) kept.
fn rebuild(original: &str, lead_lines: &[String], kept: &[String]) -> String {
    let mut next = 0;
    let mut out: Vec<String> = Vec::new();
    for line in original.lines() {
        let t = line.trim();
        if t.is_empty() || is_rule(line) {
            out.push(line.trim_end().to_string());
        } else if lead_lines.get(next).is_some_and(|l| l == t) {
            out.push(kept[next].clone());
            next += 1;
        } else {
            out.push(line.trim_end().to_string());
        }
    }
    out.join("\n").trim().to_string()
}

/// The reply for one region.
pub fn region_json(id: &str, kind: Kind, merged: &Merged, description: Option<&str>, notes: &[String]) -> Value {
    let mut v = json!({
        "id": id,
        "kind": kind,
        "text": merged.text,
        "confidence": merged.confidence,
        "readers": merged.readers,
        "disagreements": merged.disagreements,
    });
    if let Some(d) = description {
        v["description"] = json!(d);
    }
    if !notes.is_empty() {
        v["notes"] = json!(notes);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(reader: &str, text: &str) -> Reading {
        Reading { reader: reader.into(), text: text.into() }
    }

    #[test]
    fn effort_and_kind_parse_with_defaults() {
        assert_eq!(Effort::parse(""), Some(Effort::Balanced));
        assert_eq!(Effort::parse("Thorough"), Some(Effort::Thorough));
        assert_eq!(Effort::parse("max"), None);
        assert_eq!(Kind::parse(""), Some(Kind::Page));
        assert_eq!(Kind::parse("figure"), Some(Kind::Figure));
        assert_eq!(Kind::parse("map"), None);
    }

    #[test]
    fn tidy_turns_an_html_table_into_a_markdown_table() {
        let html = "# Title\n<table><tr><td>Lot</td><td>Part</td></tr><tr><td>LT-1</td><td>Bolt<br>M6</td></tr></table>\nPage 1";
        assert_eq!(tidy(html), "Title\n\n| Lot | Part |\n|---|---|\n| LT-1 | Bolt M6 |\n\nPage 1");
        assert!(plausible(Kind::Table, &tidy("<table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table>")));
        assert_eq!(tidy("**Total** 4"), "Total 4");
        assert_eq!(tidy("plain text"), "plain text");
    }

    #[test]
    fn a_tidied_html_reading_agrees_with_a_markdown_reading() {
        let html = tidy("<table><tr><td>Item</td><td>Qty</td></tr><tr><td>Bolt</td><td>12</td></tr></table>");
        let md = "| Item | Qty |\n|---|---|\n| Bolt | 12 |";
        let m = merge(&[r("ocr", &html), r("fast", md)]);
        assert_eq!(m.confidence, 1.0);
    }

    #[test]
    fn an_empty_reply_is_not_plausible() {
        assert!(!plausible(Kind::Page, "   \n"));
        assert!(!plausible(Kind::Page, "ab"));
        assert!(plausible(Kind::Text, "Quarterly results"));
    }

    #[test]
    fn a_table_needs_rows_of_one_width() {
        let good = "| a | b |\n|---|---|\n| 1 | 2 |";
        assert!(plausible(Kind::Table, good));
        assert!(!plausible(Kind::Table, "| a | b |\n|---|---|"));
        assert!(!plausible(Kind::Table, "| a | b |\n|---|---|\n| 1 | 2 | 3 |"));
        assert!(!plausible(Kind::Table, "just words, no table"));
    }

    #[test]
    fn one_reader_alone_is_capped() {
        let m = merge(&[r("fast", "Page 3\nTotal 41")]);
        assert_eq!(m.confidence, 0.6);
        assert!(m.disagreements.is_empty());
        assert_eq!(m.readers, vec!["fast"]);
    }

    #[test]
    fn nothing_read_is_confidence_zero() {
        let m = merge(&[r("fast", ""), r("ocr", "  ")]);
        assert_eq!(m.confidence, 0.0);
        assert!(m.text.is_empty());
        assert!(m.readers.is_empty());
    }

    #[test]
    fn readers_that_agree_give_full_confidence_whatever_the_spacing() {
        let a = "| Item | Qty |\n|------|-----|\n| Bolt | 12 |";
        let b = "|Item|Qty|\n|---|---|\n|Bolt|12|";
        let m = merge(&[r("ocr", a), r("fast", b)]);
        assert_eq!(m.confidence, 1.0);
        assert!(m.disagreements.is_empty());
        assert_eq!(m.text, a);
    }

    #[test]
    fn a_disagreement_keeps_the_lead_and_lists_the_other_reading() {
        let m = merge(&[r("ocr", "Total 4,150\nPage 3"), r("fast", "Total 4,160\nPage 3")]);
        assert_eq!(m.text, "Total 4,150\nPage 3");
        assert_eq!(m.disagreements.len(), 1);
        assert_eq!(m.disagreements[0].line, 1);
        assert_eq!(m.disagreements[0].alternatives, vec![Alternative { reader: "fast".into(), text: "Total 4,160".into() }]);
        assert!((m.confidence - 0.75).abs() < 0.001, "{}", m.confidence);
    }

    #[test]
    fn two_readers_outvote_the_lead() {
        let m = merge(&[r("ocr", "Rate 8.5%"), r("fast", "Rate 6.5%"), r("third", "Rate 6.5%")]);
        assert_eq!(m.text, "Rate 6.5%");
        assert_eq!(m.disagreements.len(), 1);
        assert_eq!(m.disagreements[0].kept, "Rate 6.5%");
        assert_eq!(m.disagreements[0].alternatives[0].reader, "ocr");
    }

    #[test]
    fn a_line_only_another_reader_saw_is_reported_not_added() {
        let m = merge(&[r("ocr", "Alpha"), r("fast", "Alpha\nZulu footnote about warranty")]);
        assert_eq!(m.text, "Alpha");
        assert!(m.disagreements.iter().any(|d| d.line == 0 && d.alternatives[0].text.contains("Zulu")));
        assert!(m.confidence < 1.0);
    }

    #[test]
    fn a_leading_empty_reader_hands_the_lead_to_the_next() {
        let m = merge(&[r("fast", ""), r("ocr", "Hello there")]);
        assert_eq!(m.text, "Hello there");
        assert_eq!(m.readers, vec!["ocr"]);
        assert_eq!(m.confidence, 0.6);
    }

    #[test]
    fn region_json_carries_the_description_and_notes_only_when_present() {
        let m = merge(&[r("ocr", "x y z")]);
        let plain = region_json("p1", Kind::Page, &m, None, &[]);
        assert!(plain.get("description").is_none() && plain.get("notes").is_none());
        let full = region_json("f1", Kind::Figure, &m, Some("A bar chart."), &["fast reader skipped".to_string()]);
        assert_eq!(full["description"], "A bar chart.");
        assert_eq!(full["notes"][0], "fast reader skipped");
        assert_eq!(full["kind"], "figure");
    }
}
