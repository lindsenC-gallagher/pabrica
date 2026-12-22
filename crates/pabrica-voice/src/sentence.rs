//! The part of Claude's answer that is read aloud: its first sentence, as plain words.

/// The longest spoken text; a sentence past it is cut at a word.
const MAX_CHARS: usize = 300;

/// Words ending in a full stop that do not end a sentence.
const ABBREVIATIONS: &[&str] = &["e.g", "i.e", "vs", "mr", "mrs", "ms", "dr", "approx"];

/// The first sentence of a Markdown answer, without the Markdown. Empty when there is no text.
pub fn first_sentence(markdown: &str) -> String {
    let para = first_paragraph(markdown);
    let plain = strip_inline(&para);
    let cut = sentence_end(&plain).map_or(plain.as_str(), |end| &plain[..end]);
    cap(cut.trim())
}

/// The first paragraph's lines joined, skipping headings, code blocks, tables and blank lines
/// before it. A list item counts as a paragraph of its own.
fn first_paragraph(markdown: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut fenced = false;
    for line in markdown.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            if !out.is_empty() {
                break;
            }
            continue;
        }
        if fenced || t.starts_with('|') {
            continue;
        }
        // A heading is a title, not something to say.
        if t.starts_with('#') {
            if out.is_empty() {
                continue;
            }
            break;
        }
        let body = strip_block(t);
        let starts_block = body.len() != t.len();
        if body.is_empty() {
            if out.is_empty() {
                continue;
            }
            break;
        }
        if starts_block && !out.is_empty() {
            break;
        }
        out.push(body);
        if starts_block {
            break;
        }
    }
    out.join(" ")
}

/// A line without its quote mark, or list bullet or number.
fn strip_block(line: &str) -> &str {
    let t = line.trim_start_matches('>').trim_start();
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(bullet) {
            return rest.trim_start();
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0
        && let Some(rest) = t[digits..]
            .strip_prefix(". ")
            .or_else(|| t[digits..].strip_prefix(") "))
    {
        return rest.trim_start();
    }
    t
}

/// Drops emphasis marks and code ticks, and keeps only the text of a `[text](url)` link.
fn strip_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '['
            && let Some(close) = rest.find("](")
            && let Some(end) = rest[close..].find(')')
        {
            out.push_str(&rest[1..close]);
            rest = &rest[close + end + 1..];
            continue;
        }
        if !matches!(c, '*' | '`') && !rest.starts_with("__") {
            out.push(c);
        }
        rest = &rest[if rest.starts_with("__") {
            2
        } else {
            c.len_utf8()
        }..];
    }
    out
}

/// The byte just past the first sentence's closing mark, if the text has one before its end.
fn sentence_end(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !matches!(c, '.' | '!' | '?' | '…') {
            continue;
        }
        // Closing quotes and brackets belong to the sentence.
        let mut end = i + c.len_utf8();
        while let Some(&(j, q)) = chars.peek() {
            if matches!(q, '"' | '\'' | ')' | '”' | '’') {
                end = j + q.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let at_space = chars.peek().is_none_or(|&(_, n)| n.is_whitespace());
        if at_space && !(c == '.' && is_abbreviation(&text[..i])) {
            return Some(end);
        }
    }
    None
}

fn is_abbreviation(before: &str) -> bool {
    let word = before
        .rsplit(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("")
        .to_lowercase();
    ABBREVIATIONS.contains(&word.as_str())
}

fn cap(text: &str) -> String {
    if text.chars().count() <= MAX_CHARS {
        return text.to_owned();
    }
    let cut: String = text.chars().take(MAX_CHARS).collect();
    match cut.rfind(char::is_whitespace) {
        Some(i) => cut[..i].trim_end().to_owned(),
        None => cut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_first_sentence() {
        assert_eq!(
            first_sentence("You have two reviews waiting. The first is PR 42."),
            "You have two reviews waiting."
        );
    }

    #[test]
    fn question_and_exclamation_marks_end_a_sentence() {
        assert_eq!(first_sentence("Done! It merged."), "Done!");
        assert_eq!(
            first_sentence("Want me to merge it? I can."),
            "Want me to merge it?"
        );
    }

    #[test]
    fn dots_inside_words_and_numbers_do_not_end_it() {
        assert_eq!(
            first_sentence("Version 3.5 changed config.yaml in v1.2. Then more."),
            "Version 3.5 changed config.yaml in v1.2."
        );
    }

    #[test]
    fn abbreviations_do_not_end_it() {
        assert_eq!(
            first_sentence("Some pods, e.g. doors-api, crashed. Look at the logs."),
            "Some pods, e.g. doors-api, crashed."
        );
    }

    #[test]
    fn markdown_is_dropped() {
        assert_eq!(
            first_sentence("## Summary\n\n**PR 42** fixes `parse`. See [the PR](https://x/42)."),
            "PR 42 fixes parse."
        );
        assert_eq!(
            first_sentence("**PR 42** fixes `parse` in [the repo](https://x). More."),
            "PR 42 fixes parse in the repo."
        );
    }

    #[test]
    fn a_list_reads_its_lead_in_line() {
        assert_eq!(
            first_sentence("You have three reviews:\n- PR 1\n- PR 2"),
            "You have three reviews:"
        );
        assert_eq!(
            first_sentence("- First item. Second.\n- Next"),
            "First item."
        );
        assert_eq!(
            first_sentence("1. Open the board.\n2. Scroll."),
            "Open the board."
        );
    }

    #[test]
    fn a_paragraph_without_a_stop_is_read_whole() {
        assert_eq!(
            first_sentence("Board is open\nand scrolled down\n\nNext part."),
            "Board is open and scrolled down"
        );
    }

    #[test]
    fn code_blocks_before_the_text_are_skipped() {
        assert_eq!(
            first_sentence("```rust\nfn x() {}\n```\nThat compiles. Yes."),
            "That compiles."
        );
    }

    #[test]
    fn quotes_closing_a_sentence_stay() {
        assert_eq!(
            first_sentence("He said \"ship it.\" Then left."),
            "He said \"ship it.\""
        );
    }

    #[test]
    fn snake_case_keeps_its_underscores() {
        assert_eq!(
            first_sentence("Set max_parallel_agents. Then save."),
            "Set max_parallel_agents."
        );
    }

    #[test]
    fn empty_and_long_answers() {
        assert_eq!(first_sentence("  \n\n"), "");
        let long = "word ".repeat(100);
        let s = first_sentence(&long);
        assert!(s.chars().count() <= MAX_CHARS);
        assert!(s.ends_with("word"));
    }
}
