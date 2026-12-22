//! Symbols for the Files tab: go to symbol, the outline, breadcrumbs and sticky scroll. They come
//! from the language server's `documentSymbol` when one runs, else from a line scanner here that
//! knows brace languages, Python, Ruby, YAML and Markdown well enough to find their way around.

use std::path::Path;

use gpui_component::input::Rope;
use lsp_types as lt;

/// One symbol, in file order with its depth (an outline flattened).
#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    pub name: String,
    pub kind: lt::SymbolKind,
    /// The line and character column of its name.
    pub line: u32,
    pub col: u32,
    /// The last line of its body.
    pub end: u32,
    pub depth: usize,
}

/// A short word for a kind, shown before the name.
pub fn kind_label(k: lt::SymbolKind) -> &'static str {
    match k {
        lt::SymbolKind::FUNCTION => "fn",
        lt::SymbolKind::METHOD | lt::SymbolKind::CONSTRUCTOR => "method",
        lt::SymbolKind::CLASS => "class",
        lt::SymbolKind::STRUCT => "struct",
        lt::SymbolKind::ENUM => "enum",
        lt::SymbolKind::INTERFACE => "interface",
        lt::SymbolKind::MODULE | lt::SymbolKind::NAMESPACE | lt::SymbolKind::PACKAGE => "module",
        lt::SymbolKind::PROPERTY | lt::SymbolKind::FIELD => "field",
        lt::SymbolKind::CONSTANT => "const",
        lt::SymbolKind::VARIABLE => "var",
        lt::SymbolKind::KEY => "key",
        lt::SymbolKind::STRING => "#",
        lt::SymbolKind::TYPE_PARAMETER => "type",
        _ => "sym",
    }
}

/// A `documentSymbol` reply as a flat outline, columns turned into characters with `text`.
pub fn from_lsp(r: lt::DocumentSymbolResponse, text: &Rope) -> Vec<Symbol> {
    let col = |p: lt::Position| super::lsp::from_lsp(text, p).character;
    let mut out = Vec::new();
    match r {
        lt::DocumentSymbolResponse::Nested(v) => {
            fn walk(
                v: Vec<lt::DocumentSymbol>,
                depth: usize,
                col: &dyn Fn(lt::Position) -> u32,
                out: &mut Vec<Symbol>,
            ) {
                let mut v = v;
                v.sort_by_key(|s| (s.range.start.line, s.range.start.character));
                for s in v {
                    out.push(Symbol {
                        name: s.name,
                        kind: s.kind,
                        line: s.selection_range.start.line,
                        col: col(s.selection_range.start),
                        end: s.range.end.line,
                        depth,
                    });
                    walk(s.children.unwrap_or_default(), depth + 1, col, out);
                }
            }
            walk(v, 0, &col, &mut out);
        }
        lt::DocumentSymbolResponse::Flat(mut v) => {
            v.sort_by_key(|s| {
                let r = s.location.range;
                (r.start.line, r.start.character, u32::MAX - r.end.line)
            });
            let mut open: Vec<u32> = Vec::new();
            for s in v {
                let r = s.location.range;
                while open.last().is_some_and(|&end| end < r.start.line) {
                    open.pop();
                }
                out.push(Symbol {
                    name: s.name,
                    kind: s.kind,
                    line: r.start.line,
                    col: col(r.start),
                    end: r.end.line,
                    depth: open.len(),
                });
                open.push(r.end.line);
            }
        }
    }
    out
}

/// The symbols around `line`, outermost first.
pub fn enclosing(symbols: &[Symbol], line: u32) -> Vec<&Symbol> {
    let mut chain: Vec<&Symbol> = Vec::new();
    for s in symbols.iter().filter(|s| s.line <= line && line <= s.end) {
        chain.truncate(s.depth);
        if chain.len() == s.depth {
            chain.push(s);
        }
    }
    chain
}

/// The headers sticky scroll shows over `top`, the first line in view: the symbols it is inside
/// whose own line has scrolled away, at most `max`, innermost kept.
pub fn sticky(symbols: &[Symbol], top: u32, max: usize) -> Vec<&Symbol> {
    let mut chain: Vec<&Symbol> = enclosing(symbols, top)
        .into_iter()
        .filter(|s| s.line < top && s.end > s.line)
        .collect();
    let extra = chain.len().saturating_sub(max);
    chain.drain(..extra);
    chain
}

/// Which scanner a file gets, by its extension.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Family {
    Braces { rust: bool },
    Python,
    Ruby,
    Yaml,
    Markdown,
}

fn family(path: &Path) -> Option<Family> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => Family::Braces { rust: true },
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "cs" | "c" | "cc" | "cpp"
        | "cxx" | "h" | "hh" | "hpp" | "hxx" | "java" | "go" | "kt" | "swift" | "scala" | "php"
        | "dart" => Family::Braces { rust: false },
        "py" => Family::Python,
        "rb" | "rake" => Family::Ruby,
        "yml" | "yaml" => Family::Yaml,
        "md" | "markdown" => Family::Markdown,
        _ => return None,
    })
}

/// Whether the scanner knows this file's language.
pub fn scannable(path: &Path) -> bool {
    family(path).is_some()
}

/// The symbols the line scanner finds in `text`, for files no language server covers.
pub fn scan(path: &Path, text: &str) -> Vec<Symbol> {
    match family(path) {
        Some(Family::Braces { rust }) => scan_braces(text, rust),
        Some(Family::Python) => scan_indented(text, &["def", "async def", "class"]),
        Some(Family::Ruby) => scan_indented(text, &["def", "class", "module"]),
        Some(Family::Yaml) => scan_yaml(text),
        Some(Family::Markdown) => scan_markdown(text),
        None => Vec::new(),
    }
}

const MODIFIERS: &[&str] = &[
    "pub",
    "export",
    "default",
    "async",
    "unsafe",
    "static",
    "public",
    "private",
    "protected",
    "internal",
    "abstract",
    "sealed",
    "override",
    "virtual",
    "readonly",
    "partial",
    "inline",
    "declare",
    "final",
    "open",
    "extern",
    "constexpr",
    "explicit",
    "friend",
    "new",
];
const NOT_CALLS: &[&str] = &[
    "if", "for", "while", "switch", "catch", "return", "new", "using", "lock", "foreach", "sizeof",
    "typeof", "nameof", "await", "else", "do", "try", "throw", "yield", "case", "fixed", "match",
    "when", "with", "assert", "delete", "defined", "elif", "loop",
];

/// The code of a line with strings and comments blanked out, so braces in them do not count.
fn code_of(line: &str, in_comment: &mut bool, rust: bool) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if *in_comment {
            if c == '*' && next == Some('/') {
                *in_comment = false;
                i += 1;
            }
            out.push(' ');
        } else if c == '/' && next == Some('/') {
            break;
        } else if c == '/' && next == Some('*') {
            *in_comment = true;
            out.push(' ');
            i += 1;
        } else if c == '"' || c == '`' || (c == '\'' && !(rust && is_lifetime(&chars, i))) {
            out.push(c);
            i += 1;
            while i < chars.len() && chars[i] != c {
                if chars[i] == '\\' {
                    i += 1;
                }
                out.push(' ');
                i += 1;
            }
            out.push(c);
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// A Rust `'a` lifetime rather than a `'x'` char literal.
fn is_lifetime(chars: &[char], i: usize) -> bool {
    let (a, b) = (chars.get(i + 1), chars.get(i + 2));
    !(a == Some(&'\\') || b == Some(&'\''))
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier at the start of `s`.
fn ident(s: &str) -> &str {
    let end = s.find(|c: char| !is_ident(c)).unwrap_or(s.len());
    &s[..end]
}

/// A declaration on a code line: its kind, name, and the byte offset of the name in `code`.
fn declaration(code: &str, rust: bool) -> Option<(lt::SymbolKind, String, usize)> {
    use lt::SymbolKind as K;
    let lead = code.len() - code.trim_start().len();
    let mut rest = code.trim_start();
    // Attributes and modifiers before the keyword.
    loop {
        if rust && rest.starts_with("const fn ") {
            rest = &rest[6..];
            continue;
        }
        if rest.starts_with("pub(") {
            rest = rest[rest.find(')')? + 1..].trim_start();
            continue;
        }
        if rest.starts_with('[') && !rust {
            // C# attributes on the same line: `[Fact] public void X()`.
            rest = rest[rest.find(']')? + 1..].trim_start();
            continue;
        }
        let word = ident(rest);
        if !word.is_empty() && MODIFIERS.contains(&word) && rest[word.len()..].starts_with(' ') {
            rest = rest[word.len()..].trim_start();
            continue;
        }
        if rust && rest.starts_with("extern \"") {
            rest = rest[rest[8..].find('"')? + 9..].trim_start();
            continue;
        }
        break;
    }
    let at = |s: &str| code.len() - s.len();
    let word = ident(rest);
    let keyword = |kind: K, after: &str| {
        let after = after.trim_start().trim_start_matches('*').trim_start();
        let name = ident(after);
        (!name.is_empty()).then(|| (kind, name.to_string(), at(after)))
    };
    let after = &rest[word.len()..];
    let kind = match word {
        "fn" | "function" | "func" | "def" | "fun" => Some(K::FUNCTION),
        "struct" | "record" | "union" => Some(K::STRUCT),
        "enum" => Some(K::ENUM),
        "trait" | "interface" | "protocol" => Some(K::INTERFACE),
        "mod" | "module" | "namespace" => Some(K::MODULE),
        "class" | "object" => Some(K::CLASS),
        "type" if !rust || after.trim_start().starts_with(|c: char| c.is_alphabetic()) => {
            Some(K::TYPE_PARAMETER)
        }
        _ => None,
    };
    if let Some(kind) = kind
        && after.starts_with([' ', '*'])
    {
        return keyword(kind, after);
    }
    if word == "impl" && (after.starts_with(' ') || after.starts_with('<')) {
        let body = after.split('{').next().unwrap_or(after);
        let body = skip_generics(body.trim_start()).trim();
        let name = body.split(" where").next().unwrap_or(body).trim();
        return (!name.is_empty()).then(|| (K::CLASS, format!("impl {name}"), lead));
    }
    // `const name = (...) =>` and `const name = function`.
    if matches!(word, "let" | "var" | "const")
        && let Some((_, value)) = after.split_once('=')
    {
        let name = ident(after.trim_start());
        let value = value.trim_start();
        let func = value.starts_with("function")
            || (value.contains("=>") && (value.starts_with('(') || value.starts_with("async")));
        let at = at(after.trim_start());
        return (func && !name.is_empty()).then(|| (K::FUNCTION, name.to_string(), at));
    }
    // A method or function in a C-like language: `Type Name(` with a type-only prefix.
    let paren = rest.find('(')?;
    let before = rest[..paren].trim_end();
    let name_start = before
        .rfind(|c: char| !(is_ident(c) || c == ':' || c == '~'))
        .map_or(0, |i| i + 1);
    let name = &before[name_start..];
    let prefix = &before[..name_start];
    let first = ident(rest);
    if name.is_empty()
        || name.starts_with(':')
        || !name.starts_with(|c: char| is_ident(c) || c == '~')
        || NOT_CALLS.contains(&name)
        || NOT_CALLS.contains(&first)
        || prefix.contains(['=', '(', '.', '"', '\'', ',', ')', '!', '?', '+', '|'])
        || rest.trim_end().ends_with(';')
        || rest.starts_with(['.', ')', '}', '-', '+', '*', '&', '!'])
        || (rust && !prefix.is_empty())
    {
        return None;
    }
    let kind = if prefix.trim().is_empty() {
        K::FUNCTION
    } else {
        K::METHOD
    };
    Some((kind, name.to_string(), at(&rest[name_start..])))
}

/// `s` with a leading `<...>` dropped.
fn skip_generics(s: &str) -> &str {
    if !s.starts_with('<') {
        return s;
    }
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return &s[i + 1..];
                }
            }
            _ => {}
        }
    }
    s
}

fn scan_braces(text: &str, rust: bool) -> Vec<Symbol> {
    let mut out: Vec<Symbol> = Vec::new();
    // Open symbols: their index and the brace depth their body opened at.
    let mut open: Vec<(usize, i32)> = Vec::new();
    let mut depth = 0i32;
    let mut in_comment = false;
    // A declaration still waiting for its `{`, which C# and C++ put on the next line.
    let mut waiting: Option<(Symbol, u32)> = None;
    for (n, line) in text.lines().enumerate() {
        let n = n as u32;
        let code = code_of(line, &mut in_comment, rust);
        if let Some((kind, name, at)) = declaration(&code, rust) {
            let col = line.get(..at).map_or(0, |s| s.chars().count()) as u32;
            waiting = Some((
                Symbol {
                    name,
                    kind,
                    line: n,
                    col,
                    end: n,
                    depth: open.len(),
                },
                n,
            ));
        }
        for c in code.chars() {
            match c {
                '{' => {
                    if let Some((sym, _)) = waiting.take() {
                        out.push(Symbol {
                            depth: open.len(),
                            ..sym
                        });
                        open.push((out.len() - 1, depth));
                    }
                    depth += 1;
                }
                '}' => {
                    depth -= 1;
                    while open.last().is_some_and(|&(_, d)| d >= depth) {
                        if let Some((i, _)) = open.pop() {
                            out[i].end = n;
                        }
                    }
                }
                ';' => {
                    // `type X = ...;` keeps; a bare prototype or call does not.
                    if let Some((sym, _)) = waiting.take()
                        && matches!(
                            sym.kind,
                            lt::SymbolKind::TYPE_PARAMETER | lt::SymbolKind::STRUCT
                        )
                    {
                        out.push(Symbol {
                            depth: open.len(),
                            ..sym
                        });
                    }
                }
                _ => {}
            }
        }
        // A `{` more than a line after the declaration belongs to something else.
        if waiting
            .as_ref()
            .is_some_and(|(_, at)| n > *at && !code.trim().is_empty())
        {
            waiting = None;
        }
    }
    let last = text.lines().count().saturating_sub(1) as u32;
    for (i, _) in open {
        out[i].end = last;
    }
    out
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Python and Ruby: `keywords` at any indent, each ending before the next line indented no deeper.
fn scan_indented(text: &str, keywords: &[&str]) -> Vec<Symbol> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        let Some(kw) = keywords
            .iter()
            .find(|k| t.starts_with(**k) && t[k.len()..].starts_with(' '))
        else {
            continue;
        };
        let after = t[kw.len()..].trim_start();
        let name: String = after
            .chars()
            .take_while(|c| is_ident(*c) || *c == '.' || *c == ':' || *c == '?' || *c == '!')
            .collect();
        // Python's `class A:` ends with the colon; Ruby's `A::B` keeps its own.
        let name = name.trim_end_matches(':').to_string();
        if name.is_empty() {
            continue;
        }
        let indent = indent_of(line);
        let next = lines[n + 1..]
            .iter()
            .position(|l| !l.trim().is_empty() && indent_of(l) <= indent)
            .map(|i| n + 1 + i);
        // Ruby's `end` closes the block on the same indent; else it ends at its last line.
        let end = match next {
            Some(at) if lines[at].trim() == "end" => at,
            _ => {
                let mut e = next.unwrap_or(lines.len()) - 1;
                while e > n && lines[e].trim().is_empty() {
                    e -= 1;
                }
                e
            }
        };
        while open.last().is_some_and(|&i: &usize| {
            let s: &Symbol = &out[i];
            (s.end as usize) < n
        }) {
            open.pop();
        }
        let kind = match *kw {
            "class" => lt::SymbolKind::CLASS,
            "module" => lt::SymbolKind::MODULE,
            _ if !open.is_empty() => lt::SymbolKind::METHOD,
            _ => lt::SymbolKind::FUNCTION,
        };
        out.push(Symbol {
            name,
            kind,
            line: n as u32,
            col: (line.len() - after.len()) as u32,
            end: end as u32,
            depth: open.len(),
        });
        open.push(out.len() - 1);
    }
    out
}

/// YAML: keys at the top two levels of indent.
fn scan_yaml(text: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = text.lines().collect();
    let mut levels: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with('#') || t.starts_with('-') {
            continue;
        }
        let Some((key, _)) = t.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches(['"', '\'']);
        if key.is_empty() || key.contains(' ') && !t.starts_with(['"', '\'']) {
            continue;
        }
        let indent = indent_of(line);
        while levels.last().is_some_and(|&l| l >= indent) {
            levels.pop();
        }
        if levels.len() >= 2 {
            continue;
        }
        let end = lines[n + 1..]
            .iter()
            .position(|l| {
                let lt = l.trim_start();
                !lt.is_empty() && !lt.starts_with('#') && indent_of(l) <= indent
            })
            .map_or(lines.len() - 1, |i| n + i);
        out.push(Symbol {
            name: key.to_string(),
            kind: lt::SymbolKind::KEY,
            line: n as u32,
            col: indent as u32,
            end: end as u32,
            depth: levels.len(),
        });
        levels.push(indent);
    }
    out
}

/// Markdown: headings, outside code fences.
fn scan_markdown(text: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = text.lines().collect();
    let mut heads: Vec<(usize, usize, String)> = Vec::new();
    let mut fence = false;
    for (n, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        if fence || level == 0 || level > 6 || !line[level..].starts_with(' ') {
            continue;
        }
        heads.push((n, level, line[level..].trim().to_string()));
    }
    let mut stack: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    for (i, (n, level, name)) in heads.iter().enumerate() {
        let end = heads[i + 1..]
            .iter()
            .find(|(_, l, _)| l <= level)
            .map_or(lines.len().saturating_sub(1), |(m, _, _)| m - 1);
        while stack.last().is_some_and(|l| l >= level) {
            stack.pop();
        }
        out.push(Symbol {
            name: name.clone(),
            kind: lt::SymbolKind::STRING,
            line: *n as u32,
            col: (*level + 1) as u32,
            end: end as u32,
            depth: stack.len(),
        });
        stack.push(*level);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[Symbol]) -> Vec<String> {
        v.iter()
            .map(|s| format!("{}{} {}-{}", " ".repeat(s.depth), s.name, s.line, s.end))
            .collect()
    }

    #[test]
    fn rust_items_nest_with_their_bodies() {
        let t = "pub struct A {\n    x: u8,\n}\n\nimpl<T> Foo for A {\n    pub(crate) fn go(&self) -> &'a str {\n        let s = \"}\";\n        s\n    }\n}\n\nfn main() {}\n";
        let s = scan(Path::new("a.rs"), t);
        assert_eq!(
            names(&s),
            ["A 0-2", "impl Foo for A 4-9", " go 5-8", "main 11-11"]
        );
        assert_eq!(s[2].col, 18, "the name's column");
        assert_eq!(s[2].kind, lt::SymbolKind::FUNCTION);
    }

    #[test]
    fn typescript_and_csharp_find_classes_methods_and_arrow_functions() {
        let ts = "export class Door {\n  open(at: number): void {\n    if (x) {\n    }\n  }\n}\nexport const close = async (d: Door) => {\n};\nfunction lock() {\n}\ntype Id = string;\n";
        assert_eq!(
            names(&scan(Path::new("d.ts"), ts)),
            ["Door 0-5", " open 1-4", "close 6-7", "lock 8-9", "Id 10-10"]
        );
        let cs = "namespace Gallagher\n{\n    public class Door : IDoor\n    {\n        [Fact]\n        public async Task<bool> Open(int at)\n        {\n            return Call(at);\n        }\n    }\n}\n";
        assert_eq!(
            names(&scan(Path::new("Door.cs"), cs)),
            ["Gallagher 0-10", " Door 2-9", "  Open 5-8"]
        );
    }

    #[test]
    fn python_yaml_and_markdown_use_indent_and_headings() {
        let py = "class A:\n    def go(self):\n        pass\n\ndef main():\n    pass\n";
        assert_eq!(
            names(&scan(Path::new("a.py"), py)),
            ["A 0-2", " go 1-2", "main 4-5"]
        );
        let yaml = "jobs:\n  build:\n    steps:\n      - run: x\non: push\n";
        assert_eq!(
            names(&scan(Path::new("ci.yml"), yaml)),
            ["jobs 0-3", " build 1-3", "on 4-4"]
        );
        let md = "# Title\ntext\n## A\n```\n# not\n```\n## B\n# Next\n";
        assert_eq!(
            names(&scan(Path::new("r.md"), md)),
            ["Title 0-6", " A 2-5", " B 6-6", "Next 7-7"]
        );
        assert!(scan(Path::new("x.txt"), "fn a() {}").is_empty());
    }

    #[test]
    fn enclosing_and_sticky_follow_the_nesting() {
        let t = "impl A {\n    fn a() {\n        1;\n        2;\n    }\n}\n";
        let s = scan(Path::new("a.rs"), t);
        let at = |l| -> Vec<String> { enclosing(&s, l).iter().map(|s| s.name.clone()).collect() };
        assert_eq!(at(3), ["impl A", "a"]);
        assert_eq!(at(5), ["impl A"]);
        let st =
            |l, m| -> Vec<String> { sticky(&s, l, m).iter().map(|s| s.name.clone()).collect() };
        assert_eq!(st(3, 3), ["impl A", "a"]);
        assert_eq!(st(1, 3), ["impl A"], "a's own line is still in view");
        assert_eq!(st(3, 1), ["a"], "the innermost is kept");
    }

    #[test]
    fn lsp_symbols_flatten_with_character_columns() {
        let text = Rope::from("😀 fn a() {\n}\n");
        let pos = |l, c| lt::Position::new(l, c);
        #[allow(deprecated)]
        let nested = lt::DocumentSymbol {
            name: "a".into(),
            detail: None,
            kind: lt::SymbolKind::FUNCTION,
            tags: None,
            deprecated: None,
            range: lt::Range::new(pos(0, 0), pos(1, 1)),
            selection_range: lt::Range::new(pos(0, 6), pos(0, 7)),
            children: Some(vec![]),
        };
        let s = from_lsp(lt::DocumentSymbolResponse::Nested(vec![nested]), &text);
        assert_eq!(
            (s[0].line, s[0].col, s[0].end),
            (0, 5, 1),
            "UTF-16 6 is char 5"
        );
    }
}
