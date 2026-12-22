//! Which language server handles a file, and where to find it on this PC.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// One way to start a server: its program name and arguments.
#[derive(Debug)]
pub struct Program {
    pub name: &'static str,
    pub args: &'static [&'static str],
    /// Shipped next to pabrica.exe, in a folder of its own name (tsgo).
    pub bundled: bool,
}

/// A language server pabrica knows, with its programs in order of preference.
#[derive(Debug)]
pub struct Server {
    pub id: &'static str,
    /// For people: "TypeScript".
    pub label: &'static str,
    pub programs: &'static [Program],
    /// How to install one, said plainly. `{tools}` is pabrica's own tools folder.
    pub install: &'static str,
}

pub static TYPESCRIPT: Server = Server {
    id: "typescript",
    label: "TypeScript",
    programs: &[
        // Microsoft's native TypeScript (the Go port), shipped with pabrica.
        Program {
            name: "tsgo",
            args: &["--lsp", "--stdio"],
            bundled: true,
        },
        Program {
            name: "typescript-language-server",
            args: &["--stdio"],
            bundled: false,
        },
    ],
    install: "pabrica ships tsgo next to pabrica.exe, and it is missing here. Rebuild pabrica to fetch it, or install the fallback: npm i -g typescript-language-server typescript",
};

pub static CSHARP: Server = Server {
    id: "csharp",
    label: "C#",
    programs: &[Program {
        name: "csharp-ls",
        args: &[],
        bundled: false,
    }],
    install: "C# needs csharp-ls. Install it into pabrica's tools folder with: dotnet tool install csharp-ls --version 0.28.0 --tool-path \"{tools}\"",
};

pub static CPP: Server = Server {
    id: "cpp",
    label: "C and C++",
    programs: &[Program {
        name: "clangd",
        args: &["--background-index=false", "--log=error"],
        bundled: false,
    }],
    install: "C and C++ need clangd. Unzip clangd-windows from github.com/clangd/clangd/releases into \"{tools}\", or install LLVM (winget install LLVM.LLVM).",
};

pub static YAML: Server = Server {
    id: "yaml",
    label: "YAML",
    programs: &[Program {
        name: "yaml-language-server",
        args: &["--stdio"],
        bundled: false,
    }],
    install: "YAML needs yaml-language-server. Install it with: npm install --prefix \"{tools}\\node\" yaml-language-server",
};

pub static RUBY: Server = Server {
    id: "ruby",
    label: "Ruby",
    programs: &[
        Program {
            name: "ruby-lsp",
            args: &[],
            bundled: false,
        },
        Program {
            name: "solargraph",
            args: &["stdio"],
            bundled: false,
        },
    ],
    install: "Ruby needs ruby-lsp or solargraph on PATH. Install one with: gem install ruby-lsp (it builds a native extension, so the Ruby needs its devkit).",
};

pub static SERVERS: [&Server; 5] = [&TYPESCRIPT, &CSHARP, &CPP, &YAML, &RUBY];

/// The server for a file and the file's LSP language id, by its extension.
pub fn for_path(path: &Path) -> Option<(&'static Server, &'static str)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "ts" | "mts" | "cts" => (&TYPESCRIPT, "typescript"),
        "tsx" => (&TYPESCRIPT, "typescriptreact"),
        "js" | "mjs" | "cjs" => (&TYPESCRIPT, "javascript"),
        "jsx" => (&TYPESCRIPT, "javascriptreact"),
        "cs" => (&CSHARP, "csharp"),
        "c" => (&CPP, "c"),
        "cc" | "cpp" | "cxx" | "c++" | "h" | "hh" | "hpp" | "hxx" | "ipp" | "inl" => (&CPP, "cpp"),
        "yml" | "yaml" => (&YAML, "yaml"),
        "rb" | "rake" | "gemspec" | "ru" => (&RUBY, "ruby"),
        _ => return None,
    })
}

/// Where programs are looked for.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// Folders that hold bundled servers, each in a folder of its own name (next to pabrica.exe).
    pub bundled: Vec<PathBuf>,
    /// pabrica's own tools folder (`<data>/tools`), for servers installed there.
    pub tools: Option<PathBuf>,
    /// PATH.
    pub path: Option<OsString>,
    /// Extensions to try (PATHEXT on Windows).
    pub exts: Vec<String>,
    /// More folders to try last, e.g. Visual Studio's own clangd.
    pub extra: Vec<PathBuf>,
}

impl Places {
    /// This PC: next to the running exe, `<data>/tools`, PATH, and the usual LLVM folders.
    pub fn system(data_dir: &Path) -> Self {
        let mut bundled = Vec::new();
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(Path::to_path_buf))
        {
            // A test binary runs from `target/<profile>/deps`; the bundle sits one up.
            if let Some(up) = dir.parent() {
                bundled.push(up.to_path_buf());
            }
            bundled.insert(0, dir);
        }
        let mut extra = Vec::new();
        if cfg!(windows) {
            let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
            if let Some(pf) = pf {
                extra.push(pf.join("LLVM").join("bin"));
                // Visual Studio's "C++ Clang tools" component.
                for vs in subdirs(&pf.join("Microsoft Visual Studio")) {
                    for edition in subdirs(&vs) {
                        extra.push(edition.join(r"VC\Tools\Llvm\x64\bin"));
                    }
                }
            }
        }
        Self {
            bundled,
            tools: Some(data_dir.join("tools")),
            path: std::env::var_os("PATH"),
            exts: program_exts(),
            extra,
        }
    }

    /// The first of `server`'s programs found, or the plain note saying how to install one.
    pub fn find(&self, server: &Server) -> Result<(PathBuf, &'static Program), String> {
        for p in server.programs {
            if let Some(found) = self.find_program(p) {
                return Ok((found, p));
            }
        }
        let tools = self
            .tools
            .as_ref()
            .map(|t| t.display().to_string())
            .unwrap_or_default();
        Err(server.install.replace("{tools}", &tools))
    }

    fn find_program(&self, p: &Program) -> Option<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if p.bundled {
            dirs.extend(self.bundled.iter().map(|d| d.join(p.name)));
        }
        if let Some(t) = &self.tools {
            dirs.push(t.clone());
            dirs.push(t.join("node").join("node_modules").join(".bin"));
            // An unzipped release, e.g. `clangd_23.1.0/bin`.
            dirs.extend(
                subdirs(t)
                    .into_iter()
                    .filter(|d| {
                        d.file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with(p.name))
                    })
                    .map(|d| d.join("bin")),
            );
        }
        if let Some(path) = &self.path {
            dirs.extend(std::env::split_paths(path));
        }
        dirs.extend(self.extra.iter().cloned());
        dirs.iter().find_map(|dir| {
            self.exts
                .iter()
                .map(|ext| dir.join(format!("{}{ext}", p.name)))
                .find(|f| f.is_file())
        })
    }
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    // Newest version first, so it is found first.
    v.sort();
    v.reverse();
    v
}

/// The extensions to try for a program name on this OS.
pub fn program_exts() -> Vec<String> {
    if cfg!(windows) {
        let var = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        var.split(';')
            .map(str::to_lowercase)
            // Only what Command can start; PATHEXT also lists .js and .vbs.
            .filter(|e| matches!(e.as_str(), ".exe" | ".cmd" | ".bat" | ".com"))
            .collect()
    } else {
        vec![String::new()]
    }
}
