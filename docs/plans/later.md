# Later

Ideas and leftovers we agreed to park. Newest first.

- **Built-in code editor (2026-12-18).** Read a PR's source inside pabrica while reviewing: file tree over the row's clone, syntax highlighting for TS, C#, C++ and YAML (gpui-component's code editor uses tree-sitter), LSP go to definition and find references (`typescript-language-server`, `csharp-ls`, `clangd`, `yaml-language-server`), and vim keys. Feasible but large; vim modal editing is the biggest part. Step 1 is done (2026-12-19): the row Files tab, read-only with a tree and highlighting. Next: LSP for TypeScript only, then editing and vim keys. Before building more, check for an existing library to reuse instead of writing it ourselves: Zed's editor crates (also GPUI), gpui-component's own LSP hooks in `EditorState::lsp`, and an existing vim-mode crate (2026-12-19, your note).
