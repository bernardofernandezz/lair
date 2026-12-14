//! Repo map: a compact outline of the workspace (the types, functions and classes each source file
//! defines, with their signatures), most relevant to the request first, fitted into a token budget and
//! handed to the agent with the question, so a small-context model knows where things are without
//! spending steps listing and reading files.
//!
//! Outlines come from a per-language line heuristic (Rust, TypeScript/JavaScript, Python, Go, C-like,
//! and a keyword fallback), not a parser: a map only has to point the model at the right file, and the
//! heuristic is a few dozen lines where tree-sitter would be a grammar per language in the binary.
//! Outlines are cached by file modification time. In a git repository the file list is git's, so
//! .gitignore is respected.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

/// Files looked at, at most, and the largest one outlined.
const MAX_FILES: usize = 5000;
const MAX_BYTES: u64 = 512 * 1024;
/// Definitions kept per file, and characters per signature.
const MAX_SYMBOLS: usize = 40;
const SIG_CHARS: usize = 120;
/// Changed files read for the names they use (what they reference), and how much of each.
const MAX_FOCUS_FILES: usize = 12;
const FOCUS_BYTES: usize = 64 * 1024;
/// Folders never outlined when the workspace is not a git repository.
const SKIP_DIRS: &[&str] =
    &["node_modules", "target", "dist", "build", "__pycache__", "venv", "vendor", "out", "coverage"];
const CODE: &[&str] = &[
    "rs", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "kts", "cs", "c", "h", "cpp",
    "hpp", "cc", "rb", "php", "swift", "scala", "lua",
];

/// One definition in a file.
#[derive(Clone, Debug, PartialEq)]
struct Symbol {
    /// What it is called (empty for an `impl` block or an anonymous default export).
    name: String,
    sig: String,
    /// Inside a type or impl block: shown indented under it.
    nested: bool,
    /// Usable from other files (`pub`, exported, not `_private`…): kept when a file's whole outline won't fit.
    public: bool,
}

type Cache = HashMap<PathBuf, (SystemTime, Vec<Symbol>)>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

/// The outline of the workspace for `request`, within about `budget` tokens (~3 characters each);
/// `None` when the workspace has no source files.
pub fn render(ws: &Path, request: &str, budget: usize) -> Option<String> {
    let (files, changed) = files(ws);
    let mut found: Vec<(String, SystemTime, Vec<Symbol>)> = Vec::new();
    {
        let mut cache = CACHE.lock().unwrap();
        for rel in files.iter().filter(|f| is_code(f)).take(MAX_FILES) {
            let path = ws.join(rel);
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            let Ok(modified) = meta.modified() else { continue };
            if !meta.is_file() || meta.len() > MAX_BYTES {
                continue;
            }
            let symbols = match cache.get(&path) {
                Some((at, s)) if *at == modified => s.clone(),
                _ => {
                    let s = std::fs::read_to_string(&path).map(|t| outline(ext(rel), &t)).unwrap_or_default();
                    cache.insert(path, (modified, s.clone()));
                    s
                }
            };
            found.push((rel.clone(), modified, symbols));
        }
    }
    if found.is_empty() {
        return None;
    }
    let mut referenced = String::new();
    for rel in changed.iter().filter(|f| is_code(f)).take(MAX_FOCUS_FILES) {
        if let Ok(text) = std::fs::read_to_string(ws.join(rel)) {
            referenced.extend(text.chars().take(FOCUS_BYTES));
            referenced.push('\n');
        }
    }
    let mut by_age: Vec<SystemTime> = found.iter().map(|f| f.1).collect();
    by_age.sort_unstable_by(|a, b| b.cmp(a));
    let recent = by_age.get(9).copied().unwrap_or(SystemTime::UNIX_EPOCH);
    let asked = words(request);
    let uses = words(&referenced);
    let mut ranked: Vec<(usize, &str, &[Symbol])> = found
        .iter()
        .map(|(rel, at, s)| {
            (score(rel, s, request, &asked, &uses, changed.contains(rel), *at >= recent), rel.as_str(), s.as_slice())
        })
        .collect();
    // Best first; among equals, the file defining more sits higher, then by path for a stable order.
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.2.len().cmp(&a.2.len())).then(a.1.cmp(b.1)));
    let ranked: Vec<(&str, &[Symbol])> = ranked.into_iter().map(|(_, rel, s)| (rel, s)).collect();
    Some(fit(&ranked, budget * 3))
}

/// How relevant a file is to the request: named in it, changed, defining names the request or the
/// changed files use, or recently modified.
fn score(
    rel: &str,
    symbols: &[Symbol],
    request: &str,
    asked: &HashSet<String>,
    uses: &HashSet<String>,
    changed: bool,
    recent: bool,
) -> usize {
    let path = rel.to_lowercase();
    let stem = Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut s = 0;
    if request.to_lowercase().contains(&path) || (stem.len() >= 3 && asked.contains(&stem)) {
        s += 10;
    }
    s += 2 * path.split(['/', '.', '_', '-']).filter(|p| p.len() >= 3 && asked.contains(*p)).count().min(3);
    s += 6 * usize::from(changed) + 2 * usize::from(recent);
    let names = || symbols.iter().filter(|x| x.name.len() >= 3).map(|x| x.name.to_lowercase());
    s += 3 * names().filter(|n| asked.contains(n)).count().min(3);
    s += names().filter(|n| uses.contains(n)).count().min(5);
    s
}

/// The ranked outlines in `max_chars`: whole files while they fit, else their public part, else just a
/// file's path and how much it defines, so the model still knows it is there.
fn fit(ranked: &[(&str, &[Symbol])], max_chars: usize) -> String {
    let mut out = String::from(
        "# Repo map\nSource files and what they define, most relevant to the request first (an outline, not \
         the code: read a file before changing it).\n",
    );
    // Room kept for the closing line that counts what was left out.
    let max_chars = max_chars.saturating_sub(60);
    let mut skipped = 0;
    let block = |rel: &str, symbols: &mut dyn Iterator<Item = &Symbol>| {
        let lines: String = symbols.map(|s| format!("{}{}\n", if s.nested { "    " } else { "  " }, s.sig)).collect();
        format!("{rel}\n{lines}")
    };
    for (rel, symbols) in ranked {
        let left = max_chars.saturating_sub(out.chars().count());
        let whole = block(rel, &mut symbols.iter());
        let public = block(rel, &mut symbols.iter().filter(|s| s.public));
        if let Some(b) = [whole, public].into_iter().find(|b| b.chars().count() <= left && b.contains("\n  ")) {
            out.push_str(&b);
            continue;
        }
        let short = match symbols.len() {
            0 => format!("{rel}\n"),
            n => format!("{rel} ({n} definitions)\n"),
        };
        if short.chars().count() <= left {
            out.push_str(&short);
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 {
        out.push_str(&format!("({skipped} more files left out; list_dir shows them)\n"));
    }
    out
}

/// Lowercased identifiers of at least 3 characters in `text`.
fn words(text: &str) -> HashSet<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| w.len() >= 3).map(str::to_lowercase).collect()
}

fn ext(rel: &str) -> &str {
    rel.rsplit_once('.').map_or("", |(_, e)| e)
}

pub fn is_code(rel: &str) -> bool {
    CODE.contains(&ext(rel))
}

/// The workspace's files, relative to it, and the ones changed since the last commit. In a git
/// repository, git's view (tracked and untracked, ignored left out); else a walk skipping build folders.
fn files(ws: &Path) -> (Vec<String>, HashSet<String>) {
    let git = |args: &[&str]| -> Option<Vec<String>> {
        let out = Command::new("git").args(args).current_dir(ws).stdin(Stdio::null()).stderr(Stdio::null()).output();
        let out = out.ok().filter(|o| o.status.success())?;
        Some(
            String::from_utf8_lossy(&out.stdout)
                .split(['\0', '\n'])
                .filter(|l| !l.is_empty())
                .map(Into::into)
                .collect(),
        )
    };
    let (Some(tracked), Some(untracked)) =
        (git(&["ls-files", "-c", "-z"]), git(&["ls-files", "-o", "--exclude-standard", "-z"]))
    else {
        let mut all = Vec::new();
        walk(ws, ws, &mut all);
        return (all, HashSet::new());
    };
    let mut changed: HashSet<String> =
        git(&["diff", "--name-only", "--relative", "HEAD"]).unwrap_or_default().into_iter().collect();
    changed.extend(untracked.iter().cloned());
    (tracked.into_iter().chain(untracked).collect(), changed)
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if out.len() >= MAX_FILES || name.starts_with('.') {
            continue;
        }
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            if !SKIP_DIRS.contains(&name.as_str()) {
                walk(root, &path, out);
            }
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// The definitions in a source file, in order.
fn outline(ext: &str, text: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut in_class = false;
    for (i, line) in lines.iter().enumerate() {
        if out.len() >= MAX_SYMBOLS {
            break;
        }
        let t = line.trim_start();
        let indent: usize = line[..line.len() - t.len()].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') && ext != "rs" && ext != "py" {
            continue;
        }
        let public = match ext {
            "rs" => t.starts_with("pub") || t.starts_with("impl"),
            "c" | "h" | "cpp" | "hpp" | "cc" => !t.starts_with("static "),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
                if indent == 0 {
                    t.starts_with("export ")
                } else {
                    !t.starts_with("private ") && !t.starts_with('#')
                }
            }
            _ => !t.starts_with("private "),
        };
        let name = match ext {
            // Unit tests sit at the end of a Rust file; they say nothing about where things are.
            "rs" if t.starts_with("#[cfg(test)]") => break,
            "rs" => rust(t, indent),
            "py" => python(t, indent),
            "go" => go(t, indent),
            "c" | "h" | "cpp" | "hpp" | "cc" => c_like(t, indent),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
                let found = script(t, indent, in_class);
                if indent == 0 && !t.starts_with('}') {
                    in_class = found.as_ref().is_some_and(|_| t.contains("class "));
                }
                found
            }
            _ => generic(t, indent),
        };
        if let Some(name) = name {
            let public = match ext {
                "py" => public && !name.starts_with('_'),
                "go" => name.starts_with(char::is_uppercase) || name == "main",
                _ => public,
            };
            out.push(Symbol { sig: signature(&lines[i..]), nested: indent > 0, public, name });
        }
    }
    out
}

/// The leading identifier of `s`.
fn ident(s: &str) -> String {
    s.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$').collect()
}

/// `s` without any of the leading `words`, in any order.
fn strip<'a>(mut s: &'a str, words: &[&str]) -> &'a str {
    while let Some(rest) = words.iter().find_map(|w| s.strip_prefix(w)) {
        s = rest.trim_start();
    }
    s
}

/// The name after the first of `keywords` that `s` starts with.
fn after(s: &str, keywords: &[&str]) -> Option<String> {
    keywords.iter().find_map(|k| s.strip_prefix(k)).map(|rest| ident(rest.trim_start()))
}

fn rust(t: &str, indent: usize) -> Option<String> {
    if indent > 4 {
        return None;
    }
    let t = match t.strip_prefix("pub(") {
        Some(rest) => rest.split_once(')').map_or(rest, |(_, r)| r.trim_start()),
        None => t,
    };
    let t = strip(t, &["pub ", "async ", "const ", "unsafe ", "extern \"C\" ", "default "]);
    if indent > 0 {
        return after(t, &["fn "]);
    }
    if t.starts_with("impl ") || t.starts_with("impl<") {
        return Some(String::new());
    }
    after(t, &["fn ", "struct ", "enum ", "trait ", "type ", "union ", "macro_rules! "])
}

fn python(t: &str, indent: usize) -> Option<String> {
    if indent > 4 {
        return None;
    }
    let t = strip(t, &["async "]);
    if indent > 0 { after(t, &["def "]) } else { after(t, &["def ", "class "]) }
}

fn go(t: &str, indent: usize) -> Option<String> {
    if indent > 0 {
        return None;
    }
    if let Some(rest) = t.strip_prefix("func ") {
        // A method: `func (r *T) Name(…)`.
        let rest = if rest.starts_with('(') { rest.split_once(')').map_or("", |(_, r)| r.trim_start()) } else { rest };
        return Some(ident(rest));
    }
    after(t, &["type "])
}

/// TypeScript and JavaScript: top-level declarations, exported or not, and the methods of a class.
fn script(t: &str, indent: usize, in_class: bool) -> Option<String> {
    if indent == 0 {
        let t = strip(t, &["export ", "default ", "declare ", "abstract ", "async "]);
        if let Some(name) = after(t, &["function* ", "function ", "class ", "interface ", "enum "]) {
            return Some(name);
        }
        if t.starts_with("type ") && t.contains('=') {
            return after(t, &["type "]);
        }
        let arrow = t.contains("=>") || t.contains("= function") || t.contains("= async function");
        return after(t, &["const ", "let "]).filter(|_| arrow);
    }
    if !in_class || indent > 4 || !t.trim_end().ends_with('{') {
        return None;
    }
    let t =
        strip(t, &["public ", "private ", "protected ", "static ", "readonly ", "override ", "async ", "get ", "set "]);
    let name = ident(t);
    const CONTROL: &[&str] = &["if", "for", "while", "switch", "return", "catch", "function", "constructor"];
    let call = t[name.len()..].starts_with('(') || t[name.len()..].starts_with('<');
    (call && !name.is_empty() && !CONTROL.contains(&name.as_str())).then_some(name)
}

/// C and C++: a definition at the margin, `type name(args)` not ending in `;`, and types.
fn c_like(t: &str, indent: usize) -> Option<String> {
    if indent > 0 {
        return None;
    }
    if let Some(name) = after(strip(t, &["typedef "]), &["struct ", "class ", "enum ", "union ", "namespace "]) {
        return Some(name).filter(|n| !n.is_empty());
    }
    let t = t.trim_end();
    let open = t.find('(')?;
    if t.ends_with(';') || !t.chars().next()?.is_alphabetic() {
        return None;
    }
    let before = t[..open].trim_end();
    let name: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    const NOT: &[&str] = &["if", "for", "while", "switch", "return", "sizeof", "else"];
    (before.contains(' ') && !name.is_empty() && !NOT.contains(&name.as_str())).then_some(name)
}

/// Java, Kotlin, C#, Ruby, PHP, Swift, Scala, Lua: lines that open with a declaring keyword.
fn generic(t: &str, indent: usize) -> Option<String> {
    if indent > 4 {
        return None;
    }
    const MODIFIERS: &[&str] = &[
        "public ",
        "private ",
        "protected ",
        "internal ",
        "static ",
        "final ",
        "abstract ",
        "sealed ",
        "open ",
        "override ",
        "export ",
        "data ",
        "async ",
        "partial ",
        "inline ",
        "suspend ",
        "virtual ",
        "local ",
    ];
    const KEYWORDS: &[&str] = &[
        "class ",
        "interface ",
        "struct ",
        "enum ",
        "trait ",
        "object ",
        "record ",
        "def ",
        "fun ",
        "func ",
        "function ",
        "module ",
        "protocol ",
        "extension ",
    ];
    after(strip(t, MODIFIERS), KEYWORDS).filter(|n| !n.is_empty())
}

/// A definition's signature from its first line on: through a parameter list that spans lines, up to the
/// body (`{`, `:` in Python) or the end of the line, whitespace collapsed.
fn signature(lines: &[&str]) -> String {
    let mut sig = String::new();
    let mut depth = 0i32;
    'lines: for line in lines.iter().take(8) {
        for c in line.trim().chars() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                '{' if depth <= 0 => break 'lines,
                _ => {}
            }
            sig.push(c);
        }
        if depth <= 0 {
            break;
        }
        sig.push(' ');
    }
    let sig = sig.split_whitespace().collect::<Vec<_>>().join(" ").replace("( ", "(").replace(", )", ")");
    let sig = sig.trim_end_matches([';', ':', ' ', '=']).trim_end_matches(" where");
    match sig.char_indices().nth(SIG_CHARS) {
        Some((i, _)) => format!("{}…", &sig[..i]),
        None => sig.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(ext: &str, text: &str) -> Vec<(String, String)> {
        outline(ext, text).into_iter().map(|s| (s.name, s.sig)).collect()
    }

    #[test]
    fn rust_outlines_items_and_methods_but_not_tests() {
        let src = "use x;\npub struct Store {\n    db: u8,\n}\nimpl Store {\n    pub fn open(\n        path: &Path,\n    ) -> Result<Self> {\n        let fn_like = 1;\n    }\n}\npub(crate) async fn run(a: u8) -> u8 { a }\nconst N: u8 = 1;\n#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n";
        assert_eq!(
            names("rs", src),
            [
                ("Store".into(), "pub struct Store".into()),
                (String::new(), "impl Store".into()),
                ("open".into(), "pub fn open(path: &Path) -> Result<Self>".into()),
                ("run".into(), "pub(crate) async fn run(a: u8) -> u8".into()),
            ]
        );
    }

    #[test]
    fn other_languages_outline_their_definitions() {
        let ts = "import x from 'y';\nexport function App({ a }: { a: number }) {\n}\nexport const useThing = () => {\n};\nconst N = 3;\nexport class Api {\n  private base = '';\n  async read(id: string): Promise<T> {\n    if (x) {\n    }\n  }\n}\nexport type Mode = \"a\" | \"b\";\n";
        let found: Vec<String> = names("tsx", ts).into_iter().map(|(n, _)| n).collect();
        assert_eq!(found, ["App", "useThing", "Api", "read", "Mode"]);
        assert_eq!(names("tsx", ts)[0].1, "export function App({ a }: { a: number })");
        let py = "import os\nclass Store:\n    def get(self, k: str) -> int:\n        def inner():\n            pass\nasync def main():\n    pass\n";
        assert_eq!(names("py", py).into_iter().map(|(n, _)| n).collect::<Vec<_>>(), ["Store", "get", "main"]);
        assert_eq!(names("py", py)[1].1, "def get(self, k: str) -> int");
        let go = "package x\nfunc (s *Server) Run(ctx context.Context) error {\n}\ntype Server struct {\n}\nfunc main() {}\n";
        assert_eq!(names("go", go).into_iter().map(|(n, _)| n).collect::<Vec<_>>(), ["Run", "Server", "main"]);
        let c =
            "#include <x.h>\nstatic int add(int a, int b) {\n  return a + b;\n}\nint decl(void);\nstruct point {\n};\n";
        assert_eq!(names("c", c).into_iter().map(|(n, _)| n).collect::<Vec<_>>(), ["add", "point"]);
        let java = "package a;\npublic class Main {\n    public static void main(String[] a) {}\n}\n";
        assert_eq!(names("java", java).into_iter().map(|(n, _)| n).collect::<Vec<_>>(), ["Main"]);
    }

    #[test]
    fn files_named_or_defining_what_the_request_mentions_rank_first() {
        let sym = |n: &str| Symbol { name: n.into(), sig: format!("fn {n}()"), nested: false, public: true };
        let asked = words("fix the compact summary in turn.rs");
        let none = HashSet::new();
        let plain = score("src/util.rs", &[sym("random_id")], "", &asked, &none, false, false);
        let named = score("src/turn.rs", &[sym("run")], "fix turn.rs", &asked, &none, false, false);
        let defines = score("src/x.rs", &[sym("summary")], "", &asked, &none, false, false);
        let changed = score("src/util.rs", &[sym("random_id")], "", &asked, &none, true, false);
        assert!(named > defines && defines > plain && changed > plain, "{named} {defines} {changed} {plain}");
        let many: Vec<Symbol> = ["b1", "b2", "b3", "b4", "b5"].map(sym).to_vec();
        let ranked = [("a.rs", &[sym("one"), sym("two")][..]), ("b.rs", &many[..])];
        let head = fit(&[], usize::MAX).chars().count();
        let small = fit(&ranked, head + 60 + 27 + 30);
        assert!(
            small.contains("a.rs\n  fn one()\n  fn two()\n") && small.ends_with("b.rs (5 definitions)\n"),
            "{small}"
        );
        assert!(fit(&ranked, 0).contains("2 more files left out"));
        let hidden = Symbol { public: false, ..sym("helper_with_a_long_name") };
        let mixed = [("c.rs", &[sym("api"), hidden][..])];
        assert_eq!(fit(&mixed, head + 60 + 20), format!("{}c.rs\n  fn api()\n", fit(&[], usize::MAX)), "public part");
    }

    #[test]
    fn this_repository_fits_its_budget() {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR"));
        for budget in [2048, 4096] {
            let map = render(ws, "compact the conversation history in turn.rs", budget).unwrap();
            let tokens = map.chars().count() / 3;
            println!("repo map at {budget} tokens: ~{tokens} tokens, {} lines", map.lines().count());
            if std::env::var_os("LAIR_SHOW_MAP").is_some() {
                println!("{map}");
            }
            assert!(tokens <= budget, "{tokens} > {budget}");
            assert!(map.contains("src/turn.rs\n"), "the file the request names is outlined");
        }
    }
}
