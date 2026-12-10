//! What lair learns from running things, so an answer rests on what was observed rather than on the
//! model's word: which commands are checks worth re-running, which files are code, and where in the
//! project a failure points.

use std::path::Path;

/// Words that name a test or check tool (any word containing "test" counts too: `npm test`, `pytest`,
/// `go test`, `node test.js`).
const CHECKS: &[&str] = &[
    "unittest",
    "jest",
    "vitest",
    "mocha",
    "check",
    "clippy",
    "build",
    "tsc",
    "vet",
    "mypy",
    "ruff",
    "eslint",
    "py_compile",
    "--check",
    "make",
    "gradle",
    "mvn",
];
/// Programs that only read or fetch: a command led by one is not a check, whatever its arguments say.
const READERS: &[&str] =
    &["cat", "head", "tail", "less", "grep", "rg", "ls", "echo", "curl", "wget", "sed", "awk", "find"];

/// Whether `command` runs a project's tests or checks (`npm test`, `pytest -q`, `cargo check`…), so its
/// failure is worth re-running after each edit. Installs and readers (`npm install jest`, `cat test.py`) are not.
pub fn is_check(command: &str) -> bool {
    let lower = command.to_lowercase();
    lower.split(['&', ';', '|']).any(|part| {
        let words: Vec<&str> = part.split_whitespace().collect();
        let Some(first) = words.first() else { return false };
        if READERS.contains(first) || words.iter().any(|w| matches!(*w, "install" | "add" | "i" | "uninstall")) {
            return false;
        }
        words.iter().any(|w| {
            let w = w.rsplit('/').next().unwrap_or(w);
            w.contains("test") || CHECKS.contains(&w)
        })
    })
}

/// Output of a test command that ran nothing real (`npm init`'s placeholder): not a check to hold on to.
pub fn no_tests(output: &str) -> bool {
    let lower = output.to_lowercase();
    ["no test specified", "ran 0 tests", "no tests ran", "no tests found", "collected 0 items"]
        .iter()
        .any(|s| lower.contains(s))
}

/// Files whose change can be run or tested; a change to one should be shown to work.
pub fn code_file(path: &str) -> bool {
    const CODE: &[&str] = &[
        "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "rs", "go", "rb", "php", "java", "kt", "c", "cc", "cpp", "h",
        "hpp", "cs", "swift", "sh", "lua", "pl", "scala", "dart", "ex", "exs", "zig",
    ];
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    CODE.contains(&ext.as_str())
}

/// The end of `output` within `max` characters, from a line start: where test runners print failures.
pub fn tail(output: &str, max: usize) -> String {
    let total = output.chars().count();
    if total <= max {
        return output.to_owned();
    }
    let start = output.char_indices().nth(total - max).map_or(0, |(i, _)| i);
    let start = output[start..].find('\n').map_or(start, |n| start + n + 1);
    format!("…\n{}", &output[start..])
}

/// Locations shown at most, and lines around each.
const MAX_PLACES: usize = 3;
const AROUND: usize = 2;

/// The project's own source lines that a failure names (Python tracebacks, `file:line[:col]` from Node,
/// Rust, Go, TypeScript and most compilers), numbered, so the model sees the code that failed instead of
/// guessing it. Dependencies (node_modules, virtualenvs, the standard library) are skipped; the deepest
/// places come last, as tracebacks print them.
pub fn locations(output: &str, ws: &Path) -> String {
    let mut places: Vec<(String, usize)> = Vec::new();
    for (path, line) in mentions(output) {
        let Some(rel) = inside(ws, &path) else { continue };
        if !places.contains(&(rel.clone(), line)) {
            places.push((rel, line));
        }
    }
    let shown: Vec<String> = places[places.len().saturating_sub(MAX_PLACES)..]
        .iter()
        .filter_map(|(rel, line)| {
            let text = std::fs::read_to_string(ws.join(rel)).ok()?;
            let lines: Vec<&str> = text.lines().collect();
            let (from, to) = (line.saturating_sub(AROUND + 1), (line + AROUND).min(lines.len()));
            (from < to).then(|| {
                let body: Vec<String> = (from..to)
                    .map(|j| format!("{}{:>4}| {}", if j + 1 == *line { ">" } else { " " }, j + 1, lines[j]))
                    .collect();
                format!("{rel}:{line}\n{}", body.join("\n"))
            })
        })
        .collect();
    if shown.is_empty() { String::new() } else { format!("\n[the code this points to]\n{}", shown.join("\n")) }
}

/// Every `(path, line)` the output names, in order.
fn mentions(output: &str) -> Vec<(String, usize)> {
    let digits = |s: &str| s.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<usize>().ok();
    let mut found = Vec::new();
    for raw in output.lines() {
        // Python: File "path", line N
        if let Some(i) = raw.find("File \"")
            && let Some(len) = raw[i + 6..].find('"')
            && let Some(at) = raw[i + 6 + len..].find("line ")
            && let Some(n) = digits(&raw[i + 6 + len + at + 5..])
        {
            found.push((raw[i + 6..i + 6 + len].to_owned(), n));
            continue;
        }
        for word in raw.split(|c: char| c.is_whitespace() || "()'\"<>,[]".contains(c)) {
            let word = word.trim_start_matches("file://").trim_end_matches([':', '.']);
            // path:line[:col], or path(line,col) from tsc, which the split above leaves as path + line.
            let Some((path, rest)) = word.split_once(':').filter(|(p, _)| p.contains('.')) else { continue };
            if let Some(n) = digits(rest) {
                found.push((path.to_owned(), n));
            }
        }
    }
    found
}

/// `path` relative to the workspace when it is a file of the project itself, not of a dependency.
fn inside(ws: &Path, path: &str) -> Option<String> {
    const DEPENDENCIES: &[&str] =
        &["node_modules", ".venv", "venv", "site-packages", "dist-packages", "/usr/", ".cargo", "target/"];
    if DEPENDENCIES.iter().any(|d| path.contains(d)) {
        return None;
    }
    let path = Path::new(path.trim_start_matches("./"));
    let ws = ws.canonicalize().ok()?;
    let full = if path.is_absolute() { path.to_path_buf() } else { ws.join(path) };
    let full = full.canonicalize().ok()?;
    let rel = full.strip_prefix(&ws).ok()?;
    // `/` on every OS, so the model sees one spelling of a path.
    full.is_file().then(|| rel.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_and_code_files_are_told_apart() {
        for c in ["npm test", "python3 -m pytest -q", "cd app && cargo check", "go vet ./...", "npx tsc --noEmit"] {
            assert!(is_check(c), "{c}");
        }
        for c in [
            "npm install",
            "node server.js",
            "curl localhost:3000/latest",
            "ls -la",
            "npm install jest",
            "cat tests/test_a.py",
        ] {
            assert!(!is_check(c), "{c}");
        }
        assert!(code_file("src/app.py") && code_file("a/B.TS") && !code_file("README.md") && !code_file("Makefile"));
        assert!(
            no_tests("Error: no test specified")
                && no_tests("Ran 0 tests in 0.000s")
                && !no_tests("FAILED (failures=1)")
        );
        assert_eq!(tail("short", 10), "short");
        assert_eq!(tail("line one\nline two\nline three", 14), "…\nline three");
    }

    #[test]
    fn failures_point_to_the_projects_own_lines() {
        let ws = std::env::temp_dir().join(format!("lair-evidence-{}", std::process::id()));
        std::fs::create_dir_all(ws.join("pkg")).unwrap();
        std::fs::write(ws.join("pkg/core.py"), "a = 1\nb = 2\nraise KeyError('pear')\nc = 3\n").unwrap();
        std::fs::write(ws.join("app.js"), "const x = 1;\nfoo();\n").unwrap();
        let full = ws.join("pkg/core.py").canonicalize().unwrap();
        let python = format!(
            "Traceback (most recent call last):\n  File \"/usr/lib/python3.12/unittest/case.py\", line 58, in run\n  File \"{}\", line 3, in remove\nKeyError: 'pear'",
            full.display()
        );
        let shown = locations(&python, &ws);
        assert!(shown.contains("pkg/core.py:3") && shown.contains(">   3| raise KeyError('pear')"), "{shown}");
        assert!(!shown.contains("case.py"), "the standard library is not the project: {shown}");
        let node = "ReferenceError: foo is not defined\n    at Object.<anonymous> (./app.js:2:1)\n    at node_modules/x/y.js:9:1";
        let shown = locations(node, &ws);
        assert!(shown.contains("app.js:2") && shown.contains(">   2| foo();") && !shown.contains("y.js"), "{shown}");
        assert_eq!(locations("all good, no places here: 3 passed", &ws), "");
        std::fs::remove_dir_all(&ws).ok();
    }
}
