//! Compile commands for clangd, read from Visual Studio projects. The project XML is read here,
//! never given to MSBuild: evaluating a project can run code, reading it cannot.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{Error, ErrorKind, Result};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;

/// What clangd needs that no project says: where to keep the result, and this PC's Visual C++.
#[derive(Clone, Debug, Default)]
pub struct Env {
    /// The cache folder for compile commands, one subfolder per project.
    pub out: PathBuf,
    /// Visual C++ and Windows SDK header folders.
    pub system: Vec<PathBuf>,
    /// The compiler version, e.g. "1951" (`_MSC_VER`).
    pub msc: Option<String>,
    /// How long to look for a file's project before guessing the nearest.
    pub search: Duration,
}

impl Env {
    /// This PC: the newest Visual C++ tools and Windows SDK installed.
    pub fn system(cache: &Path) -> Self {
        let mut env = Self {
            out: cache.join("clangd"),
            search: Duration::from_secs(30),
            ..Self::default()
        };
        let roots = ["ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(|v| std::env::var_os(v).map(PathBuf::from));
        let (mut tools, mut kits) = (Vec::new(), Vec::new());
        for pf in roots {
            for year in dirs(&pf.join("Microsoft Visual Studio")) {
                for edition in dirs(&year) {
                    tools.extend(dirs(&edition.join(r"VC\Tools\MSVC")));
                }
            }
            kits.extend(dirs(&pf.join(r"Windows Kits\10\Include")));
        }
        tools.retain(|t| t.join("include").is_dir());
        kits.retain(|k| k.join("um").is_dir());
        if let Some(t) = tools.iter().max_by_key(|t| version(t)) {
            env.system
                .extend([t.join("include"), t.join(r"atlmfc\include")]);
            // Tools 14.51 are compiler 19.51.
            if let [_, minor, ..] = version(t)[..] {
                env.msc = Some(format!("19{minor:02}"));
            }
        }
        if let Some(k) = kits.iter().max_by_key(|k| version(k)) {
            let parts = ["ucrt", "shared", "um", "winrt", "cppwinrt"];
            env.system.extend(parts.map(|p| k.join(p)));
        }
        env.system.retain(|d| d.is_dir());
        env
    }
}

fn dirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.is_dir())
        .collect()
}

fn version(p: &Path) -> Vec<u32> {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .split('.')
        .map(|n| n.parse().unwrap_or(0))
        .collect()
}

/// A file's size and time, `None` when it is not there.
type Stamp = Option<(u64, Option<SystemTime>)>;

fn stamp(p: &Path) -> Stamp {
    std::fs::metadata(p)
        .ok()
        .map(|m| (m.len(), m.modified().ok()))
}

/// A project whose compile commands are written.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub project: PathBuf,
    /// The folder holding its `compile_commands.json`.
    pub dir: PathBuf,
    /// The nearest project, as looking for the file's own took too long.
    pub guess: bool,
    files: Vec<PathBuf>,
    inputs: Vec<(PathBuf, Stamp)>,
}

impl Prepared {
    pub fn lists(&self, file: &Path) -> bool {
        let f = key(file);
        self.files.iter().any(|p| key(p) == f)
    }

    /// Whether a project file or property sheet it came from has changed, or the result is gone.
    pub fn stale(&self) -> bool {
        self.inputs.iter().any(|(p, s)| stamp(p) != *s)
    }

    /// Keeps the commands as they are until a file changes again.
    pub fn settle(&mut self) {
        for (p, s) in &mut self.inputs {
            *s = stamp(p);
        }
    }
}

/// A project's folder unused this long goes.
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// In each project's folder; its time is when the project was last used.
const MARK: &str = "last-used";

/// Marks a project's folder as used now, and removes those unused for 30 days beside it.
pub fn used(dir: &Path) {
    let _ = mark(dir);
    if let Some(out) = dir.parent() {
        prune(out);
    }
}

fn mark(dir: &Path) -> Result<()> {
    // Some text, as Windows keeps the old time when an empty file is written empty.
    std::fs::write(
        dir.join(MARK),
        "The time of this file is when it was last used.",
    )
}

/// Removes old project folders in `out`. Links are left alone, so nothing outside it goes;
/// so is a folder without our mark.
fn prune(out: &Path) {
    let real = |p: &Path| {
        std::fs::symlink_metadata(p)
            .ok()
            .filter(|m| !m.is_symlink())
    };
    if real(out).is_none() {
        return;
    }
    for dir in std::fs::read_dir(out).into_iter().flatten().flatten() {
        let dir = dir.path();
        let old = real(&dir).is_some_and(|m| m.is_dir())
            && real(&dir.join(MARK))
                .and_then(|m| m.modified().ok()?.elapsed().ok())
                .is_some_and(|age| age > KEEP);
        // `remove_dir_all` removes a link inside, not what it points to.
        if old && let Err(e) = std::fs::remove_dir_all(&dir) {
            tracing::warn!("old compile commands {}: {e}", dir.display());
        }
    }
}

// Limits, all far past a real project. One past them is given up, so a hostile file can neither
// hang the app nor use up its memory or stack.
const MAX_FILE: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 500;
const MAX_TEXT: usize = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 100;

/// Whether `e` says a project went past a limit, in words for the tab.
pub fn gave_up(e: &Error) -> bool {
    e.kind() == ErrorKind::InvalidData
}

/// A project file's text; `None` for one too big, or no plain file.
fn read_text(p: &Path) -> Option<String> {
    let m = std::fs::metadata(p).ok()?;
    (m.is_file() && m.len() <= MAX_FILE).then(|| std::fs::read_to_string(p).ok())?
}

/// Writes the compile commands of the project that builds `file`; `None` when no project does.
/// The error is for the tab when [`gave_up`].
pub fn prepare(env: &Env, root: &Path, file: &Path) -> Result<Option<Prepared>> {
    let Some(name) = file.file_name() else {
        return Ok(None);
    };
    let name = name.to_string_lossy().to_lowercase();
    let mut projects = projects(root);
    let near = |p: &Path| {
        let (p, f) = (key(p), key(file));
        p.split('\\')
            .zip(f.split('\\'))
            .take_while(|(a, b)| a == b)
            .count()
    };
    projects.sort_by_cached_key(|p| (std::cmp::Reverse(near(p)), p.clone()));
    let started = Instant::now();
    let (mut bad, mut late) = (None, false);
    for p in &projects {
        if started.elapsed() >= env.search {
            late = true;
            break;
        }
        let Some(text) = read_text(p) else {
            continue;
        };
        if !text.to_lowercase().contains(&name) {
            continue;
        }
        match write(env, root, p) {
            Ok(done) if done.lists(file) => return Ok(Some(done)),
            // Another project may still list the file.
            Err(e) if gave_up(&e) => bad = bad.or(Some(e)),
            r => drop(r?),
        }
    }
    if let Some(e) = bad {
        return Err(e);
    }
    // Not in any project, e.g. a new header: the project whose folder it is in.
    let own = projects
        .iter()
        .find(|p| p.parent().is_some_and(|d| super::client::under(d, file)));
    // Out of time, any project beats none: they are sorted by nearness.
    let own = own.or(projects.first().filter(|_| late));
    let mut found = own.map(|p| write(env, root, p)).transpose()?;
    if let Some(p) = &mut found {
        p.guess = late;
    }
    Ok(found)
}

/// The repo's projects, from git's index: a walk of a big repo takes minutes.
fn projects(root: &Path) -> Vec<PathBuf> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(["ls-files", "-z", "--", "*.vcxproj"])
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(out) = cmd.output() else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(|p| normal(root, p))
        .collect()
}

/// Reads one project and writes its `compile_commands.json`.
pub fn write(env: &Env, root: &Path, project: &Path) -> Result<Prepared> {
    let mut hash = std::hash::DefaultHasher::new();
    key(project).hash(&mut hash);
    let stem = project.file_stem().unwrap_or_default().to_string_lossy();
    let dir = env.out.join(format!("{stem}-{:016x}", hash.finish()));
    let mut eval = Eval::new(root, project);
    eval.run();
    if let Some(why) = eval.limit.get() {
        let why = format!("Code navigation is off for this file: {stem}.vcxproj {why}.");
        return Err(Error::new(ErrorKind::InvalidData, why));
    }
    let cwd = project.parent().unwrap_or(root);
    let commands: Vec<_> = eval
        .sources
        .iter()
        .map(|(file, meta)| {
            let mut args = vec!["clang-cl.exe".to_string()];
            args.extend(arguments(env, &eval, cwd, file, meta));
            args.extend(["--".into(), file.display().to_string()]);
            json!({"directory": cwd, "file": file, "arguments": args})
        })
        .collect();
    let text = serde_json::to_string_pretty(&commands)?;
    let out = dir.join("compile_commands.json");
    std::fs::create_dir_all(&dir)?;
    mark(&dir)?;
    // An unchanged file keeps its time, so clangd does not load it again.
    if std::fs::read_to_string(&out).ok().as_deref() != Some(&text) {
        std::fs::write(&out, text)?;
    }
    let mut inputs = eval.inputs;
    inputs.push((out.clone(), stamp(&out)));
    Ok(Prepared {
        project: project.to_path_buf(),
        dir,
        guess: false,
        files: eval.sources.into_iter().map(|(f, _)| f).collect(),
        inputs,
    })
}

/// The clang-cl arguments for one file, from its MSBuild settings.
fn arguments(env: &Env, eval: &Eval, cwd: &Path, file: &Path, meta: &Meta) -> Vec<String> {
    let get = |k: &str| meta.get(k).map(String::as_str).unwrap_or_default();
    let is = |k: &str, v: &str| get(k).eq_ignore_ascii_case(v);
    let prop = |k: &str, v: &str| eval.prop(k).eq_ignore_ascii_case(v);
    let mut out: Vec<String> = vec![
        // clang rejects some of what Visual C++ accepts: go on past it, and keep warnings out.
        "-ferror-limit=0".into(),
        "-w".into(),
    ];
    let platform = eval.prop("Platform").to_lowercase();
    let target = match platform.as_str() {
        "arm64" => "aarch64",
        "win32" | "x86" => "i686",
        _ => "x86_64",
    };
    out.push(format!("--target={target}-pc-windows-msvc"));
    if let Some(v) = &env.msc {
        out.push(format!("-fmsc-version={v}"));
    }
    for d in &env.system {
        out.push(format!("/imsvc{}", d.display()));
    }
    let std = match file.extension() {
        Some(e) if e.eq_ignore_ascii_case("c") => get("languagestandard_c"),
        Some(e) if e.to_string_lossy().to_lowercase().starts_with(['h', 'i']) => {
            // clang takes a header for C unless told.
            out.push("/TP".into());
            get("languagestandard")
        }
        _ => get("languagestandard"),
    };
    if let Some(v) = std.strip_prefix("stdc") {
        out.push(format!("/std:c{}", v.replace("pp", "++")));
    }
    out.push(
        match get("runtimelibrary").to_lowercase().as_str() {
            "multithreaded" => "/MT",
            "multithreadeddebug" => "/MTd",
            "multithreadeddebugdll" => "/MDd",
            _ => "/MD",
        }
        .into(),
    );
    match get("exceptionhandling").to_lowercase().as_str() {
        "false" => {}
        "async" => out.push("/EHa".into()),
        _ => out.push("/EHsc".into()),
    }
    let strict = !is("conformancemode", "false");
    out.push(
        if strict {
            "/permissive-"
        } else {
            "/permissive"
        }
        .into(),
    );
    if is("usestandardpreprocessor", "true") {
        out.push("/Zc:preprocessor".into());
    }
    let mut defines: Vec<&str> = list(get("preprocessordefinitions")).collect();
    for (on, d) in [
        (
            prop("CharacterSet", "Unicode"),
            &["_UNICODE", "UNICODE"][..],
        ),
        (prop("CharacterSet", "MultiByte"), &["_MBCS"]),
        (prop("ConfigurationType", "DynamicLibrary"), &["_WINDLL"]),
        (prop("UseOfAtl", "Dynamic"), &["_ATL_DLL"]),
        (prop("UseOfMfc", "Dynamic"), &["_AFXDLL"]),
    ] {
        if on {
            defines.extend(d);
        }
    }
    out.extend(defines.iter().map(|d| format!("/D{d}")));
    out.extend(list(get("undefinepreprocessordefinitions")).map(|d| format!("/U{d}")));
    let mut seen = HashSet::new();
    let paths = [
        get("additionalincludedirectories"),
        &eval.prop("IncludePath"),
        &eval.prop("ExternalIncludePath"),
    ]
    .map(str::to_string);
    for d in paths.iter().flat_map(|p| list(p)) {
        let d = normal(cwd, d.trim_matches('"'));
        if seen.insert(key(&d)) {
            out.push(format!("/I{}", d.display()));
        }
    }
    out.extend(list(get("forcedincludefiles")).map(|f| format!("/FI{f}")));
    // Only what changes how code reads; the rest may be anything, clang plugins included.
    let keep = ["/Zc:", "/D", "/U", "/I", "/utf-8", "/std:", "/FI", "/J"];
    out.extend(
        get("additionaloptions")
            .split_whitespace()
            .map(|o| o.replacen('-', "/", o.starts_with('-') as usize))
            .filter(|o| keep.iter().any(|k| o.len() > 2 && o.starts_with(k)) || o == "/J"),
    );
    out
}

/// The entries of an MSBuild `a;b;c` list.
fn list(s: &str) -> impl Iterator<Item = &str> {
    s.split(';').map(str::trim).filter(|s| !s.is_empty())
}

/// `rel` from `base` with `.` and `..` worked out, in the OS's separators.
fn normal(base: &Path, rel: &str) -> PathBuf {
    let rel = if cfg!(windows) {
        rel.replace('/', "\\")
    } else {
        rel.replace('\\', "/")
    };
    let mut out = PathBuf::new();
    for c in base.join(rel).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// A path to compare with: one spelling per file.
fn key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_lowercase()
}

type Meta = BTreeMap<String, String>;

/// An XML element, owned so several files can be held at once.
struct Node {
    name: String,
    attrs: HashMap<String, String>,
    text: String,
    children: Vec<Node>,
}

impl Node {
    /// `None` when nested deeper than `levels`.
    fn from_xml(n: roxmltree::Node, levels: usize) -> Option<Self> {
        let levels = levels.checked_sub(1)?;
        Some(Self {
            name: n.tag_name().name().to_string(),
            attrs: n
                .attributes()
                .map(|a| (a.name().to_string(), a.value().to_string()))
                .collect(),
            text: n.text().unwrap_or_default().trim().to_string(),
            children: n
                .children()
                .filter(|c| c.is_element())
                .map(|c| Self::from_xml(c, levels))
                .collect::<Option<_>>()?,
        })
    }

    fn attr(&self, name: &str) -> &str {
        self.attrs.get(name).map(String::as_str).unwrap_or_default()
    }
}

/// The part of MSBuild's evaluation that C++ settings use: properties, conditions, imports and
/// `ClCompile` settings. Targets, tasks and property functions are skipped, so nothing runs.
struct Eval {
    root: PathBuf,
    project: PathBuf,
    /// Property names in lower case.
    props: HashMap<String, String>,
    /// Item definitions and items, read once every property is known, with their file.
    later: Vec<(PathBuf, Node)>,
    defaults: Meta,
    sources: Vec<(PathBuf, Meta)>,
    /// Every file read or looked for.
    inputs: Vec<(PathBuf, Stamp)>,
    /// Their keys: a file counts once, as in MSBuild.
    seen: HashSet<String>,
    /// How much more text the settings may grow by.
    left: Cell<usize>,
    /// The limit it went past, for the tab.
    limit: Cell<Option<&'static str>>,
}

impl Eval {
    fn new(root: &Path, project: &Path) -> Self {
        let mut e = Self {
            root: root.to_path_buf(),
            project: project.to_path_buf(),
            props: HashMap::new(),
            later: vec![],
            defaults: Meta::new(),
            sources: vec![],
            inputs: vec![],
            seen: HashSet::new(),
            left: Cell::new(MAX_TEXT),
            limit: Cell::new(None),
        };
        let dir = e.dir();
        let slash = |p: &Path| format!("{}{}", p.display(), std::path::MAIN_SEPARATOR);
        let name =
            |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
        let sln = dir
            .ancestors()
            .take_while(|d| super::client::under(root, d))
            .find(|d| {
                std::fs::read_dir(d).is_ok_and(|rd| {
                    rd.flatten()
                        .any(|f| f.path().extension().is_some_and(|x| x == "sln"))
                })
            })
            .unwrap_or(&dir)
            .to_path_buf();
        for (k, v) in [
            ("MSBuildProjectDirectory", dir.display().to_string()),
            ("ProjectDir", slash(&dir)),
            ("SolutionDir", slash(&sln)),
            ("MSBuildProjectName", name(project.file_stem())),
            ("ProjectName", name(project.file_stem())),
            ("MSBuildProjectFile", name(project.file_name())),
            ("MSBuildProjectFullPath", project.display().to_string()),
            ("VCTargetsPath", VC_TARGETS.into()),
        ] {
            e.set(k, v);
        }
        e
    }

    fn give_up(&self, why: &'static str) {
        self.limit.set(self.limit.get().or(Some(why)));
    }

    /// Counts `n` more bytes of settings; false once there are too many.
    fn grow(&self, n: usize) -> bool {
        match self.left.get().checked_sub(n) {
            Some(left) => self.left.set(left),
            None => self.give_up("has settings that grow too large"),
        }
        self.limit.get().is_none()
    }

    /// Whether a path may be looked at: a server's share could stall, or be sent my logon.
    fn local(&self, p: &Path) -> bool {
        !key(p).starts_with("\\\\") || super::client::under(&self.root, p)
    }

    fn dir(&self) -> PathBuf {
        self.project.parent().unwrap_or(&self.root).to_path_buf()
    }

    fn set(&mut self, k: &str, v: String) {
        self.props.insert(k.to_lowercase(), v);
    }

    /// A property, or the environment variable of that name, as MSBuild does.
    fn prop(&self, k: &str) -> String {
        self.props
            .get(&k.to_lowercase())
            .cloned()
            .or_else(|| std::env::var(k).ok())
            .unwrap_or_default()
    }

    fn run(&mut self) {
        let project = self.project.clone();
        let Some(top) = self.load(&project) else {
            return;
        };
        self.pick_configuration(&top);
        self.walk(top, &project, 0);
        if self.prop("TargetName").is_empty() {
            self.set("TargetName", self.prop("ProjectName"));
        }
        let later = std::mem::take(&mut self.later);
        for (file, node) in &later {
            self.at(file);
            if node.name == "ItemDefinitionGroup" && self.holds(node) {
                for c in node.children.iter().filter(|c| c.name == "ClCompile") {
                    if self.holds(c) {
                        let mut m = std::mem::take(&mut self.defaults);
                        self.settings(c, &mut m);
                        self.defaults = m;
                    }
                }
            }
        }
        for (file, node) in &later {
            self.at(file);
            if node.name != "ItemGroup" || !self.holds(node) {
                continue;
            }
            for c in &node.children {
                if !matches!(c.name.as_str(), "ClCompile" | "ClInclude") || !self.holds(c) {
                    continue;
                }
                let mut size: usize = self.defaults.iter().map(|(k, v)| k.len() + v.len()).sum();
                if !self.grow(size) {
                    return;
                }
                let mut meta = self.defaults.clone();
                self.settings(c, &mut meta);
                size = meta.iter().map(|(k, v)| k.len() + v.len()).sum();
                // What each file's arguments add: its include folders and the fixed ones.
                size += self.prop("IncludePath").len() + self.prop("ExternalIncludePath").len();
                let include = self.expand(c.attr("Include"), None);
                for f in list(&include).filter(|f| !f.contains('*')) {
                    if !self.grow(size + 1024) {
                        return;
                    }
                    self.sources.push((normal(&self.dir(), f), meta.clone()));
                }
            }
        }
    }

    /// Debug|x64 when the project has it, else its first Debug, else its first.
    fn pick_configuration(&mut self, top: &Node) {
        let all: Vec<(&str, &str)> = top
            .children
            .iter()
            .flat_map(|g| &g.children)
            .filter(|c| c.name == "ProjectConfiguration")
            .filter_map(|c| c.attr("Include").split_once('|'))
            .collect();
        let (c, p) = all
            .iter()
            .find(|c| **c == ("Debug", "x64"))
            .or_else(|| all.iter().find(|c| c.0 == "Debug"))
            .or(all.first())
            .copied()
            .unwrap_or(("Debug", "x64"));
        self.set("Configuration", c.into());
        self.set("Platform", p.into());
    }

    fn load(&mut self, file: &Path) -> Option<Node> {
        if !self.local(file) || !self.seen.insert(key(file)) {
            return None;
        }
        if self.seen.len() > MAX_FILES {
            self.give_up("imports too many files");
            return None;
        }
        self.inputs.push((file.to_path_buf(), stamp(file)));
        let text = read_text(file)?;
        if !self.grow(text.len()) {
            return None;
        }
        let doc = roxmltree::Document::parse(text.trim_start_matches('\u{feff}')).ok()?;
        let node = Node::from_xml(doc.root_element(), MAX_DEPTH);
        if node.is_none() {
            self.give_up("nests too deep");
        }
        node
    }

    /// Properties and imports, in file order; item groups wait until every property is known.
    fn walk(&mut self, node: Node, file: &Path, depth: usize) {
        for c in node.children {
            if self.limit.get().is_some() {
                return;
            }
            self.at(file);
            match c.name.as_str() {
                "PropertyGroup" if self.holds(&c) => {
                    for p in &c.children {
                        if self.holds(p) {
                            let v = self.expand(&p.text, None);
                            self.set(&p.name, v);
                        }
                    }
                }
                "ImportGroup" if self.holds(&c) => self.walk(c, file, depth + 1),
                "Import" if self.holds(&c) => {
                    let target = self.expand(c.attr("Project"), None);
                    let base = file.parent().unwrap_or(&self.root).to_path_buf();
                    self.import(&target, &base, depth);
                }
                "ItemDefinitionGroup" | "ItemGroup" => self.later.push((file.to_path_buf(), c)),
                _ => {}
            }
        }
    }

    fn import(&mut self, target: &str, base: &Path, depth: usize) {
        if target.is_empty() {
            return;
        }
        // Each import, and each group around one, is a level of calls here.
        if depth > MAX_DEPTH {
            return self.give_up("nests too deep");
        }
        let Some(vc) = target.strip_prefix(VC_TARGETS) else {
            return self.read(&normal(base, target), depth);
        };
        // Visual C++'s own files are not read, but these bring in the repo's and NuGet's.
        let (build, nuget) = match vc.trim_start_matches(['\\', '/']).to_lowercase().as_str() {
            "microsoft.cpp.default.props" => ("Directory.Build.props", "props"),
            "microsoft.cpp.targets" => ("Directory.Build.targets", "targets"),
            _ => return,
        };
        let dir = self.dir();
        let shared = dir
            .ancestors()
            .take_while(|d| super::client::under(&self.root, d))
            .map(|d| d.join(build))
            .find(|f| f.is_file());
        if let Some(f) = shared {
            self.read(&f, depth);
        }
        let obj = match self.prop("BaseIntermediateOutputPath") {
            p if p.is_empty() => "obj\\".into(),
            p => p,
        };
        let project = self.prop("MSBuildProjectFile");
        let f = normal(&dir, &format!("{obj}{project}.nuget.g.{nuget}"));
        self.read(&f, depth);
    }

    fn read(&mut self, file: &Path, depth: usize) {
        if let Some(n) = self.load(file) {
            self.walk(n, file, depth + 1);
        }
    }

    /// Points `MSBuildThisFile*` at the file being read.
    fn at(&mut self, file: &Path) {
        let dir = file.parent().unwrap_or(&self.root);
        let dir = format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR);
        self.set("MSBuildThisFileDirectory", dir);
        self.set("MSBuildThisFileFullPath", file.display().to_string());
    }

    fn settings(&self, node: &Node, meta: &mut Meta) {
        for s in &node.children {
            if self.holds(s) {
                let v = self.expand(&s.text, Some(meta));
                meta.insert(s.name.to_lowercase(), v);
            }
        }
    }

    /// Replaces `$(Property)`, and `%(Setting)` when `meta` is given. A property function is
    /// left empty rather than run.
    fn expand(&self, s: &str, meta: Option<&Meta>) -> String {
        let mut out = String::new();
        if !self.grow(s.len()) {
            return out;
        }
        let mut rest = s;
        while let Some(i) = rest.find(['$', '%']) {
            out.push_str(&rest[..i]);
            let (sign, tail) = rest[i..].split_at(1);
            let Some(end) = close(tail) else {
                // Left open: it is plain text to the end. Looking again at each `$(` would hang.
                if tail.starts_with('(') {
                    rest = &rest[i..];
                    break;
                }
                out.push_str(sign);
                rest = tail;
                continue;
            };
            let name = &tail[1..end];
            let value = match (sign, meta) {
                ("$", _) => self.prop(name),
                (_, Some(m)) => {
                    let name = name.rsplit('.').next().unwrap_or(name).to_lowercase();
                    m.get(&name).cloned().unwrap_or_default()
                }
                _ => String::new(),
            };
            if !self.grow(value.len()) {
                return String::new();
            }
            out.push_str(&value);
            rest = &tail[end + 1..];
        }
        out + rest
    }

    fn holds(&self, node: &Node) -> bool {
        let c = node.attr("Condition");
        c.trim().is_empty() || Condition::new(self, c).or().unwrap_or(false)
    }
}

/// Stands in for Visual C++'s own MSBuild folder in imports.
const VC_TARGETS: &str = "<vc>";

/// Where the bracket that `s` starts with closes.
fn close(s: &str) -> Option<usize> {
    if !s.starts_with('(') {
        return None;
    }
    let mut depth = 0;
    s.char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(i)
    })
}

/// An MSBuild condition: `==`, `!=`, `and`, `or`, `!`, brackets and `Exists()`. Anything else is
/// `None`, which counts as false.
struct Condition<'a> {
    eval: &'a Eval,
    tokens: std::iter::Peekable<std::vec::IntoIter<String>>,
    depth: usize,
}

impl<'a> Condition<'a> {
    fn new(eval: &'a Eval, s: &str) -> Self {
        let mut tokens = Vec::new();
        let mut rest = s.trim_start();
        while let Some(c) = rest.chars().next() {
            let n = match c {
                '\'' => rest[1..].find('\'').map_or(rest.len(), |i| i + 2),
                '=' | '!' if rest[1..].starts_with('=') => 2,
                '(' | ')' | '!' => 1,
                '$' => close(&rest[1..]).map_or(rest.len(), |i| i + 2),
                _ => rest[c.len_utf8()..]
                    .find([' ', '(', ')', '=', '!', '\'', '$'])
                    .map_or(rest.len(), |i| i + c.len_utf8()),
            };
            tokens.push(rest[..n].to_string());
            rest = rest[n..].trim_start();
        }
        Self {
            eval,
            tokens: tokens.into_iter().peekable(),
            depth: 0,
        }
    }

    fn take(&mut self, word: &str) -> bool {
        self.tokens
            .next_if(|t| t.eq_ignore_ascii_case(word))
            .is_some()
    }

    fn or(&mut self) -> Option<bool> {
        let mut v = self.and()?;
        while self.take("or") {
            v |= self.and()?;
        }
        Some(v)
    }

    fn and(&mut self) -> Option<bool> {
        let mut v = self.term()?;
        while self.take("and") {
            v &= self.term()?;
        }
        Some(v)
    }

    fn term(&mut self) -> Option<bool> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.eval.give_up("nests too deep");
            return None;
        }
        let v = self.unnested();
        self.depth -= 1;
        v
    }

    fn unnested(&mut self) -> Option<bool> {
        if self.take("!") {
            return self.term().map(|v| !v);
        }
        if self.take("(") {
            let v = self.or();
            return self.take(")").then_some(v)?;
        }
        if self.take("exists") {
            let ok = self.take("(");
            let p = self.value()?;
            let f = normal(&self.eval.dir(), &p);
            let found = !p.is_empty() && self.eval.local(&f) && f.exists();
            return (ok && self.take(")")).then_some(found);
        }
        let a = self.value()?;
        if self.take("==") {
            return Some(a.eq_ignore_ascii_case(&self.value()?));
        }
        if self.take("!=") {
            return Some(!a.eq_ignore_ascii_case(&self.value()?));
        }
        match a.to_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    fn value(&mut self) -> Option<String> {
        let t = self.tokens.next()?;
        Some(self.eval.expand(t.trim_matches('\''), None))
    }
}
