# Later

Ideas and leftovers we agreed to park. Newest first.

- **Set up any team's workflow from Settings (2026-12-18).** The cc-workspaces flow (a clone pool, one agent per clone, dev containers, `@claude` on GitHub, ADO work items, PR review rows) should be built from generic settings, with no cc-workspaces code. Pieces already generic: per-repo `pool`, `devcontainer` and `agent_prefix`, the row's agent, and per-task model, effort and clean session. Still to do: edit pipelines (which tasks a row kind gets, in what order) in Settings, pick which integrations and events make tasks, and save a whole setup as a preset another person can load and tweak.

- **Built-in code editor (2026-12-18).** Read a PR's source inside pabrica while reviewing: file tree over the row's clone, syntax highlighting for TS, C#, C++ and YAML (gpui-component's code editor uses tree-sitter), LSP go to definition and find references (`typescript-language-server`, `csharp-ls`, `clangd`, `yaml-language-server`), and vim keys. Feasible but large; vim modal editing is the biggest part. Cheaper first step: read-only files with a tree, then LSP for TypeScript only.
