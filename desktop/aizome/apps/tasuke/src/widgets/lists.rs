//! Pure Markdown-aware editing helpers for the conversation composer.
//!
//! Every edit returns a single character-offset replacement (`Edit`) so the
//! kit's `EditorContent` applies it as one undo step via `EditorAction::Replace`.

use std::ops::Range;

use aizome_kit::editor::Selection;

/// A single atomic text edit in character offsets, matching [`Selection`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub selection: Selection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ListKind {
    Bullet(char),
    Task(char),
    Ordered { num: u64, width: usize, delim: char },
    Quote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListLine {
    /// Leading whitespace character count.
    indent_chars: usize,
    /// Leading whitespace slice (exact characters preserved).
    indent: String,
    /// Marker length in characters (including trailing space).
    marker_chars: usize,
    kind: ListKind,
    /// True when there is no non-whitespace content after the marker.
    empty_content: bool,
}

#[derive(Clone, Copy, Debug)]
struct LineSpan {
    start_char: usize,
    end_char: usize,
    start_byte: usize,
    end_byte: usize,
}

fn line_spans(text: &str) -> Vec<LineSpan> {
    let mut out = Vec::new();
    let mut start_char = 0usize;
    let mut start_byte = 0usize;
    let mut chars = 0usize;
    for (b, ch) in text.char_indices() {
        if ch == '\n' {
            out.push(LineSpan { start_char, end_char: chars, start_byte, end_byte: b });
            start_char = chars + 1;
            start_byte = b + 1;
        }
        chars += 1;
    }
    out.push(LineSpan { start_char, end_char: chars, start_byte, end_byte: text.len() });
    out
}

fn line_index_at(spans: &[LineSpan], char_pos: usize) -> usize {
    for (i, s) in spans.iter().enumerate() {
        if char_pos <= s.end_char {
            return i;
        }
    }
    spans.len().saturating_sub(1)
}

/// True when `line_idx` lies inside an open fenced code block (```` ``` ```` or `~~~`).
fn inside_code_fence(text: &str, spans: &[LineSpan], line_idx: usize) -> bool {
    let mut open: Option<(char, usize)> = None;
    for span in spans.iter().take(line_idx) {
        let trimmed = text[span.start_byte..span.end_byte].trim_start();
        let Some(first) = trimmed.chars().next() else { continue };
        if first != '`' && first != '~' {
            continue;
        }
        let run = trimmed.chars().take_while(|&c| c == first).count();
        if run < 3 {
            continue;
        }
        let rest = &trimmed[run..];
        match open {
            None => {
                // Backtick info strings cannot contain backticks (CommonMark).
                if first == '~' || !rest.contains('`') {
                    open = Some((first, run));
                }
            }
            Some((fence_ch, fence_len)) => {
                if first == fence_ch && run >= fence_len && rest.trim().is_empty() {
                    open = None;
                }
            }
        }
    }
    open.is_some()
}

fn parse_list_line(line: &str) -> Option<ListLine> {
    let indent_bytes = line.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
    let indent = &line[..indent_bytes];
    let indent_chars = indent.chars().count();
    let rest = &line[indent_bytes..];

    // Blockquote: `> ` or bare `>`
    if let Some(after_gt) = rest.strip_prefix('>') {
        if after_gt.is_empty() {
            return Some(ListLine {
                indent_chars,
                indent: indent.to_owned(),
                marker_chars: 1,
                kind: ListKind::Quote,
                empty_content: true,
            });
        }
        if let Some(body) = after_gt.strip_prefix(' ') {
            return Some(ListLine {
                indent_chars,
                indent: indent.to_owned(),
                marker_chars: 2,
                kind: ListKind::Quote,
                empty_content: body.trim().is_empty(),
            });
        }
    }

    // Unordered or task list: `- `, `* `, `+ `, `- [ ] `, `- [x] `
    let mut rest_chars = rest.chars();
    if let Some(bullet @ ('-' | '*' | '+')) = rest_chars.next()
        && let Some(' ') = rest_chars.next()
    {
        let after_bullet = &rest[2..];
        if let Some(after_box) = after_bullet
            .strip_prefix("[ ]")
            .or_else(|| after_bullet.strip_prefix("[x]"))
            .or_else(|| after_bullet.strip_prefix("[X]"))
        {
            if after_box.is_empty() {
                return Some(ListLine {
                    indent_chars,
                    indent: indent.to_owned(),
                    marker_chars: 5,
                    kind: ListKind::Task(bullet),
                    empty_content: true,
                });
            }
            if let Some(body) = after_box.strip_prefix(' ') {
                return Some(ListLine {
                    indent_chars,
                    indent: indent.to_owned(),
                    marker_chars: 6,
                    kind: ListKind::Task(bullet),
                    empty_content: body.trim().is_empty(),
                });
            }
        }
        return Some(ListLine {
            indent_chars,
            indent: indent.to_owned(),
            marker_chars: 2,
            kind: ListKind::Bullet(bullet),
            empty_content: after_bullet.trim().is_empty(),
        });
    }

    // Ordered list: `1. `, `09. `, `1) `
    let digit_bytes = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_bytes > 0 && digit_bytes <= 18 {
        let after_digits = &rest[digit_bytes..];
        let mut ad_chars = after_digits.chars();
        if let Some(delim @ ('.' | ')')) = ad_chars.next()
            && let Some(' ') = ad_chars.next()
        {
            let digits = &rest[..digit_bytes];
            if let Ok(num) = digits.parse::<u64>() {
                let width = if digits.starts_with('0') && digit_bytes > 1 { digit_bytes } else { 0 };
                let body = &after_digits[2..];
                return Some(ListLine {
                    indent_chars,
                    indent: indent.to_owned(),
                    marker_chars: digit_bytes + 2,
                    kind: ListKind::Ordered { num, width, delim },
                    empty_content: body.trim().is_empty(),
                });
            }
        }
    }

    None
}

fn format_ordered_marker(num: u64, width: usize, delim: char) -> String {
    if width > 1 {
        format!("{num:0width$}{delim} ")
    } else {
        format!("{num}{delim} ")
    }
}

fn next_marker(line: &ListLine) -> String {
    match line.kind {
        ListKind::Bullet(b) => format!("{}{b} ", line.indent),
        ListKind::Task(b) => format!("{}{b} [ ] ", line.indent),
        ListKind::Quote => format!("{}> ", line.indent),
        ListKind::Ordered { num, width, delim } => {
            format!("{}{}", line.indent, format_ordered_marker(num.saturating_add(1), width, delim))
        }
    }
}

fn is_list_like(kind: &ListKind) -> bool {
    matches!(kind, ListKind::Bullet(_) | ListKind::Task(_) | ListKind::Ordered { .. })
}

/// Smart `⇧Return`: continue lists/quotes, exit on empty items, and renumber
/// following ordered-list siblings in one undoable replacement.
pub fn continue_line(text: &str, sel: Selection) -> Option<Edit> {
    let r = sel.range();
    let spans = line_spans(text);
    let start_line = line_index_at(&spans, r.start);
    let end_line = line_index_at(&spans, r.end);
    if start_line != end_line {
        return None;
    }
    if inside_code_fence(text, &spans, start_line) {
        return None;
    }
    let span = spans[start_line];
    let line_str = &text[span.start_byte..span.end_byte];
    let parsed = parse_list_line(line_str)?;
    let marker_end_char = span.start_char + parsed.indent_chars + parsed.marker_chars;
    // Only act when the selection starts at or after the marker.
    if r.start < marker_end_char {
        return None;
    }

    // Empty item: clear the marker and exit the list.
    if parsed.empty_content {
        return Some(Edit {
            range: span.start_char..span.end_char,
            text: String::new(),
            selection: Selection::caret(span.start_char),
        });
    }

    let insert_prefix = format!("\n{}", next_marker(&parsed));
    let new_caret = r.start + insert_prefix.chars().count();

    // For ordered lists, renumber contiguous following siblings at the same
    // indentation and delimiter in the same atomic replacement.
    if let ListKind::Ordered { num, width, delim } = parsed.kind {
        let mut expected = num.saturating_add(2);
        let mut renumber: Vec<(usize, Range<usize>, String)> = Vec::new();
        for (idx, next_span) in spans.iter().enumerate().skip(start_line + 1) {
            let next_str = &text[next_span.start_byte..next_span.end_byte];
            if next_str.trim().is_empty() {
                break;
            }
            let next_indent = next_str.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
            let next_indent_chars = next_str[..next_indent].chars().count();
            if next_indent_chars > parsed.indent_chars {
                // Nested sub-item or continuation line: skip over it.
                continue;
            }
            if next_indent_chars < parsed.indent_chars {
                break;
            }
            let Some(next_parsed) = parse_list_line(next_str) else { break };
            if next_parsed.indent != parsed.indent {
                break;
            }
            match next_parsed.kind {
                ListKind::Ordered { num: sib_num, width: sib_width, delim: sib_delim }
                    if sib_delim == delim =>
                {
                    let eff_width = if sib_width > 0 { sib_width } else { width };
                    if sib_num != expected {
                        let m_start = next_span.start_char + next_parsed.indent_chars;
                        let m_end = m_start + next_parsed.marker_chars;
                        let replacement = format_ordered_marker(expected, eff_width, delim);
                        renumber.push((idx, m_start..m_end, replacement));
                    }
                    expected = expected.saturating_add(1);
                }
                _ => break,
            }
        }

        if let Some((_, last_range, _)) = renumber.last() {
            let cover_end = last_range.end;
            // Build one contiguous replacement from `r.start..cover_end`.
            let chars: Vec<char> = text.chars().collect();
            let mut out = String::new();
            out.push_str(&insert_prefix);
            let mut cursor = r.end;
            for (_, m_range, m_text) in renumber {
                if m_range.start > cursor {
                    out.extend(&chars[cursor..m_range.start]);
                }
                out.push_str(&m_text);
                cursor = m_range.end;
            }
            return Some(Edit {
                range: r.start..cover_end,
                text: out,
                selection: Selection::caret(new_caret),
            });
        }
    }

    Some(Edit { range: r, text: insert_prefix, selection: Selection::caret(new_caret) })
}

/// Contextual `Tab` / `⇧Tab`: indent or outdent only when every selected line
/// is a list item. Returns `None` otherwise so Tab preserves focus traversal.
pub fn indent(text: &str, sel: Selection, outdent: bool) -> Option<Edit> {
    let r = sel.range();
    let spans = line_spans(text);
    let start_line = line_index_at(&spans, r.start);
    let mut end_line = line_index_at(&spans, r.end);
    // If a non-empty selection ends right at the start of a line, don't include that trailing line.
    if !r.is_empty() && end_line > start_line && r.end == spans[end_line].start_char {
        end_line -= 1;
    }

    if inside_code_fence(text, &spans, start_line) {
        return None;
    }

    let mut parsed_lines = Vec::with_capacity(end_line - start_line + 1);
    for (idx, &s) in spans.iter().enumerate().take(end_line + 1).skip(start_line) {
        let p = parse_list_line(&text[s.start_byte..s.end_byte])?;
        if !is_list_like(&p.kind) {
            return None;
        }
        parsed_lines.push((idx, s, p));
    }

    let cover_start = spans[start_line].start_char;
    let cover_end = spans[end_line].end_char;
    let mut out = String::new();
    let mut changed = false;
    let mut first_delta: isize = 0;
    let mut total_delta: isize = 0;

    // When indenting a single ordered item directly below another list item at
    // the same indentation, restart its nested number at 1.
    let reset_nested_ordered = !outdent
        && parsed_lines.len() == 1
        && start_line > 0
        && matches!(parsed_lines[0].2.kind, ListKind::Ordered { .. })
        && {
            let prev = spans[start_line - 1];
            parse_list_line(&text[prev.start_byte..prev.end_byte])
                .is_some_and(|p| is_list_like(&p.kind) && p.indent_chars <= parsed_lines[0].2.indent_chars)
        };

    for (pos, (_, span, parsed)) in parsed_lines.iter().enumerate() {
        if pos > 0 {
            out.push('\n');
        }
        let line_str = &text[span.start_byte..span.end_byte];
        let line_delta: isize;
        if outdent {
            if let Some(stripped) = line_str.strip_prefix("  ") {
                out.push_str(stripped);
                line_delta = -2;
                changed = true;
            } else if let Some(stripped) = line_str.strip_prefix('\t') {
                out.push_str(stripped);
                line_delta = -1;
                changed = true;
            } else if let Some(stripped) = line_str.strip_prefix(' ') {
                out.push_str(stripped);
                line_delta = -1;
                changed = true;
            } else {
                out.push_str(line_str);
                line_delta = 0;
            }
        } else if reset_nested_ordered
            && let ListKind::Ordered { num, width, delim } = parsed.kind
            && num != 1
        {
            let old_marker = format_ordered_marker(num, width, delim);
            let new_marker = format_ordered_marker(1, width, delim);
            let indent_bytes = parsed.indent.len();
            let marker_bytes = old_marker.len();
            let rest = line_str.get(indent_bytes + marker_bytes..).unwrap_or("");
            out.push_str("  ");
            out.push_str(&parsed.indent);
            out.push_str(&new_marker);
            out.push_str(rest);
            line_delta = 2 + new_marker.chars().count() as isize - old_marker.chars().count() as isize;
            changed = true;
        } else {
            out.push_str("  ");
            out.push_str(line_str);
            line_delta = 2;
            changed = true;
        }
        if pos == 0 {
            first_delta = line_delta;
        }
        total_delta += line_delta;
    }

    if !changed {
        return None;
    }

    let shift_pos = |p: usize, delta: isize, min: usize| -> usize {
        if delta >= 0 {
            p.saturating_add(delta as usize)
        } else {
            p.saturating_sub(delta.unsigned_abs()).max(min)
        }
    };

    let selection = if sel.is_empty() {
        let caret = shift_pos(sel.head, first_delta, cover_start);
        Selection::caret(caret)
    } else {
        let new_start = shift_pos(r.start, first_delta, cover_start);
        let new_end = shift_pos(r.end, total_delta, new_start);
        if sel.anchor <= sel.head {
            Selection { anchor: new_start, head: new_end }
        } else {
            Selection { anchor: new_end, head: new_start }
        }
    };

    Some(Edit { range: cover_start..cover_end, text: out, selection })
}

/// Smart `Backspace`: when the caret sits right after a list/quote marker,
/// remove the marker cleanly (or outdent an indented empty item first).
pub fn backspace(text: &str, sel: Selection) -> Option<Edit> {
    if !sel.is_empty() {
        return None;
    }
    let spans = line_spans(text);
    let line_idx = line_index_at(&spans, sel.head);
    if inside_code_fence(text, &spans, line_idx) {
        return None;
    }
    let span = spans[line_idx];
    let line_str = &text[span.start_byte..span.end_byte];
    let parsed = parse_list_line(line_str)?;
    let marker_start = span.start_char + parsed.indent_chars;
    let marker_end = marker_start + parsed.marker_chars;
    if sel.head != marker_end {
        return None;
    }

    // If indented and empty, outdent one level first.
    if parsed.empty_content && parsed.indent_chars > 0 {
        let remove = if line_str.starts_with("  ") { 2 } else { 1 };
        return Some(Edit {
            range: span.start_char..span.start_char + remove,
            text: String::new(),
            selection: Selection::caret(sel.head.saturating_sub(remove)),
        });
    }

    Some(Edit {
        range: marker_start..marker_end,
        text: String::new(),
        selection: Selection::caret(marker_start),
    })
}

/// Pasting a single HTTP(S) URL over selected text wraps it as `[selected](url)`.
pub fn paste_url_over_selection(text: &str, sel: Selection, pasted: &str) -> Option<Edit> {
    let r = sel.range();
    if r.is_empty() {
        return None;
    }
    let url = pasted.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    if url.chars().any(char::is_whitespace) || url.contains(')') {
        return None;
    }
    let selected: String = text.chars().skip(r.start).take(r.end - r.start).collect();
    if selected.is_empty() || selected.contains('\n') || selected.contains('[') || selected.contains(']') {
        return None;
    }
    // Don't double-wrap if the selection itself is already a URL.
    let trimmed_sel = selected.trim();
    if trimmed_sel.starts_with("http://") || trimmed_sel.starts_with("https://") {
        return None;
    }
    let wrapped = format!("[{selected}]({url})");
    let caret = r.start + wrapped.chars().count();
    Some(Edit { range: r, text: wrapped, selection: Selection::caret(caret) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aizome_kit::{EditorAction, EditorContent};

    fn apply(content: &mut EditorContent, edit: Edit) {
        let end = edit.range.start + edit.text.chars().count();
        content.perform(EditorAction::Replace { range: edit.range, text: edit.text });
        if edit.selection != Selection::caret(end) {
            content.perform(EditorAction::Select(edit.selection));
        }
    }

    #[test]
    fn continues_ordered_list_and_exits_on_empty_item() {
        let mut c = EditorContent::new("1. first");
        c.set_selection(Selection::caret(8));
        let e = continue_line(&c.text(), c.selection()).unwrap();
        apply(&mut c, e);
        assert_eq!(c.text(), "1. first\n2. ");
        assert_eq!(c.selection(), Selection::caret(12));

        // Pressing Shift+Return again on the empty `2. ` exits the list.
        let e2 = continue_line(&c.text(), c.selection()).unwrap();
        apply(&mut c, e2);
        assert_eq!(c.text(), "1. first\n");
        assert_eq!(c.selection(), Selection::caret(9));

        // Single undo restores `2. `.
        c.perform(EditorAction::Undo);
        assert_eq!(c.text(), "1. first\n2. ");
    }

    #[test]
    fn renumbers_following_ordered_siblings_in_one_undo_step() {
        let mut c = EditorContent::new("1. one\n2. two\n  - nested\n3. three");
        c.set_selection(Selection::caret(6)); // end of "1. one"
        let e = continue_line(&c.text(), c.selection()).unwrap();
        apply(&mut c, e);
        assert_eq!(c.text(), "1. one\n2. \n3. two\n  - nested\n4. three");
        assert_eq!(c.selection(), Selection::caret(10)); // right after "2. "

        c.perform(EditorAction::Undo);
        assert_eq!(c.text(), "1. one\n2. two\n  - nested\n3. three");
    }

    #[test]
    fn continues_mid_line_in_ordered_list_and_renumbers() {
        let mut c = EditorContent::new("1. hello world\n2. next");
        c.set_selection(Selection::caret(9)); // after "1. hello "
        let e = continue_line(&c.text(), c.selection()).unwrap();
        apply(&mut c, e);
        assert_eq!(c.text(), "1. hello \n2. world\n3. next");
        assert_eq!(c.selection(), Selection::caret(13)); // before "world"
    }

    #[test]
    fn continues_bullets_tasks_zero_padded_and_quotes() {
        for (input, expected) in [
            ("- alpha", "- alpha\n- "),
            ("* beta", "* beta\n* "),
            ("+ gamma", "+ gamma\n+ "),
            ("- [x] done", "- [x] done\n- [ ] "),
            ("  - [ ] todo", "  - [ ] todo\n  - [ ] "),
            ("09. nine", "09. nine\n10. "),
            ("1) paren", "1) paren\n2) "),
            ("> quoted", "> quoted\n> "),
        ] {
            let mut c = EditorContent::new(input);
            let len = input.chars().count();
            c.set_selection(Selection::caret(len));
            let e = continue_line(&c.text(), c.selection()).expect(input);
            apply(&mut c, e);
            assert_eq!(c.text(), expected, "for input {input:?}");
        }
    }

    #[test]
    fn skips_continuation_inside_code_fence() {
        let text = "```md\n1. inside fence";
        let len = text.chars().count();
        assert!(continue_line(text, Selection::caret(len)).is_none());

        let after_fence = "```md\ncode\n```\n1. outside";
        let len2 = after_fence.chars().count();
        let e = continue_line(after_fence, Selection::caret(len2)).unwrap();
        assert_eq!(e.text, "\n2. ");
    }

    #[test]
    fn indent_and_outdent_only_on_list_lines() {
        // Plain text returns None so Tab preserves focus traversal.
        assert!(indent("plain line", Selection::caret(5), false).is_none());

        let mut c = EditorContent::new("1. parent\n2. child");
        c.set_selection(Selection::caret(18));
        let e = indent(&c.text(), c.selection(), false).unwrap();
        apply(&mut c, e);
        assert_eq!(c.text(), "1. parent\n  1. child");

        let e2 = indent(&c.text(), c.selection(), true).unwrap();
        apply(&mut c, e2);
        assert_eq!(c.text(), "1. parent\n1. child");

        // Multi-line bullet indent.
        let mut m = EditorContent::new("- a\n- b");
        m.set_selection(Selection { anchor: 0, head: 7 });
        let e3 = indent(&m.text(), m.selection(), false).unwrap();
        apply(&mut m, e3);
        assert_eq!(m.text(), "  - a\n  - b");
    }

    #[test]
    fn backspace_removes_marker_or_outdents_empty_nested_item() {
        let mut c = EditorContent::new("  - ");
        c.set_selection(Selection::caret(4));
        let e = backspace(&c.text(), c.selection()).unwrap();
        apply(&mut c, e);
        assert_eq!(c.text(), "- ");
        assert_eq!(c.selection(), Selection::caret(2));

        let e2 = backspace(&c.text(), c.selection()).unwrap();
        apply(&mut c, e2);
        assert_eq!(c.text(), "");
        assert_eq!(c.selection(), Selection::caret(0));

        // Non-empty item with caret right after marker removes just the marker.
        let mut k = EditorContent::new("1. keep me");
        k.set_selection(Selection::caret(3));
        let e3 = backspace(&k.text(), k.selection()).unwrap();
        apply(&mut k, e3);
        assert_eq!(k.text(), "keep me");
        assert_eq!(k.selection(), Selection::caret(0));
    }

    #[test]
    fn paste_url_wraps_selected_text() {
        let text = "see Sekka docs here";
        let sel = Selection { anchor: 4, head: 14 }; // "Sekka docs"
        let e = paste_url_over_selection(text, sel, "https://sekka.computer\n").unwrap();
        assert_eq!(e.text, "[Sekka docs](https://sekka.computer)");
        assert!(paste_url_over_selection(text, Selection::caret(4), "https://sekka.computer").is_none());
        assert!(paste_url_over_selection(text, sel, "not a url").is_none());
    }
}
