//! Colours for a `.http` file, from `pabrica_http`'s line reader. The kit has no grammar for it.

use std::ops::Range;
use std::rc::Rc;

use gpui::{Context, HighlightStyle, SharedString, Window};
use gpui_component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    InputHighlighterFactory, Rope,
};
use pabrica_http::{LineKind, Token};

/// The editor language of a `.http` file.
pub const LANGUAGE: &str = "http";

pub fn factory() -> InputHighlighterFactory {
    Rc::new(|_| Some(Box::<HttpHighlighter>::default() as Box<dyn InputHighlighter>))
}

/// The theme's name for a part's colour.
fn colour(t: Token) -> &'static str {
    match t {
        Token::Separator => "title",
        Token::Comment => "comment",
        Token::NameTag | Token::HeaderName => "attribute",
        Token::Method => "keyword",
        Token::Url => "link_uri",
        Token::Value | Token::String => "string",
        Token::Defined | Token::Placeholder => "variable.special",
        Token::Key => "property",
        Token::Number => "number",
        Token::Literal => "boolean",
    }
}

#[derive(Default)]
struct HttpHighlighter {
    text: String,
    lines: Vec<(Range<usize>, LineKind)>,
}

impl HttpHighlighter {
    fn read(&mut self, text: String) {
        self.lines = pabrica_http::lines(&text);
        self.text = text;
    }
}

impl InputHighlighter for HttpHighlighter {
    fn language(&self) -> SharedString {
        LANGUAGE.into()
    }

    /// Sorts the lines by kind only; `styles` colours just the ones on screen.
    fn update(
        &mut self,
        _: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.read(text.to_string());
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut out = Vec::new();
        let mut at = range.start;
        let first = self.lines.partition_point(|(r, _)| r.end < range.start);
        for (line, kind) in self.lines[first..]
            .iter()
            .take_while(|(r, _)| r.start < range.end)
        {
            for (r, token) in pabrica_http::tokens(&self.text[line.clone()], *kind) {
                let start = (line.start + r.start).max(at);
                let end = (line.start + r.end).min(range.end);
                if start >= end {
                    continue;
                }
                if at < start {
                    out.push((at..start, HighlightStyle::default()));
                }
                out.push((
                    start..end,
                    resolver.style(colour(token)).unwrap_or_default(),
                ));
                at = end;
            }
        }
        if at < range.end {
            out.push((at..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use gpui_component::highlighter::HighlightTheme;

    use super::*;

    fn highlighter(text: &str) -> HttpHighlighter {
        let mut h = HttpHighlighter::default();
        h.read(text.to_owned());
        h
    }

    #[test]
    fn styles_cover_any_range_in_order_with_the_themes_colours() {
        let text = "### é\nGET https://{{h}}/é\nA: b\n\n{ \"k\": \"é\" }\n";
        let h = highlighter(text);
        let theme = HighlightTheme::default_dark();
        let ends: Vec<_> = (0..=text.len())
            .filter(|i| text.is_char_boundary(*i))
            .collect();
        for &a in &ends {
            for &b in ends.iter().filter(|b| **b > a) {
                let mut at = a;
                for (r, _) in h.styles(&(a..b), theme.as_ref()) {
                    assert_eq!(r.start, at);
                    assert!(r.end > r.start && text.is_char_boundary(r.end));
                    at = r.end;
                }
                assert_eq!(at, b);
            }
        }
        let get = text.find("GET").unwrap();
        let styles = h.styles(&(0..text.len()), theme.as_ref());
        let (_, style) = styles.iter().find(|(r, _)| r.start == get).unwrap();
        assert_eq!(Some(*style), theme.style("keyword"));
    }

    #[test]
    fn a_long_file_colours_only_the_lines_asked_for() {
        let text = "### a\nGET https://x\nAccept: b\n\n{ \"a\": 1 }\n\n".repeat(20_000);
        let h = highlighter(&text);
        let theme = HighlightTheme::default_dark();
        let from = text.len() / 2;
        assert!(h.styles(&(from..from + 100), theme.as_ref()).len() < 40);
    }
}
