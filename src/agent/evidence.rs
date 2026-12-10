//! What lair learns from running things, so an answer rests on what was observed rather than on the
//! model's word: which commands are checks worth re-running, which files are code, and where in the
//! project a failure points.

use std::path::Path;

/// Programs that check the work whatever they are asked to run: test runners, linters and type checkers.
const CHECKERS: &[&str] = &[
    "pytest",
    "py.test",
    "unittest",
    "py_compile",
    "mypy",
    "pyright",
    "basedpyright",
    "flake8",
    "pylint",
    "jest",
    "vitest",
    "mocha",
    "ava",
    "tsc",
    "vue-tsc",
    "svelte-check",
    "eslint",
    "oxlint",
    "stylelint",
    "phpunit",
    "phpstan",
    "rspec",
    "bats",
    "shellcheck",
    "staticcheck",
];
/// Programs whose first word says what they do: what tests, lints or type-checks, and what builds.
const SUBCOMMANDS: &[(&str, &[&str], &[&str])] = &[
    ("cargo", &["test", "t", "check", "c", "clippy"], &["build", "b"]),
    ("go", &["test", "vet"], &["build"]),
    ("ruff", &["check"], &[]),
    ("biome", &["check", "lint", "ci"], &[]),
    ("golangci-lint", &["run"], &[]),
    ("deno", &["test", "check", "lint"], &[]),
    ("dotnet", &["test"], &["build"]),
    ("swift", &["test"], &["build"]),
    ("zig", &["test"], &[]),
    ("mix", &["test"], &["compile"]),
    ("dart", &["test", "analyze"], &[]),
    ("flutter", &["test", "analyze"], &[]),
    ("rails", &["test"], &[]),
    ("playwright", &["test"], &[]),
    ("cypress", &["run"], &[]),
    ("astro", &["check"], &["build"]),
    ("next", &["lint"], &["build"]),
    ("vite", &[], &["build"]),
];
/// Formatters, which rewrite files unless asked to `--check` them.
const FORMATTERS: &[&str] = &["black", "prettier", "isort", "rustfmt"];
/// Options followed by a value, so the word after them is not the subcommand, script or target.
const VALUED: &[&str] = &[
    "-C",
    "-F",
    "-f",
    "-p",
    "-pl",
    "-w",
    "-x",
    "--config",
    "--cwd",
    "--dir",
    "--directory",
    "--file",
    "--filter",
    "--manifest-path",
    "--package",
    "--prefix",
    "--project",
    "--tests",
    "--with",
    "--workspace",
];
/// Options that make a checker say something about itself, or pass whatever it finds.
const IDLE: &[&str] = &[
    "--version",
    "-V",
    "--help",
    "-h",
    "--list",
    "--list-tests",
    "--listTests",
    "--collect-only",
    "--co",
    "--no-run",
    "--dry-run",
    "--init",
    "--showConfig",
    "--print-config",
    "--if-present",
    "--exit-zero",
    "--clearCache",
];
/// How an option starts that makes a checker change files, install, send its results out or keep running.
const ACTS: &[&str] = &[
    "fix",
    "write",
    "update",
    "apply",
    "unsafe",
    "snapshot-update",
    "add-",
    "clean",
    "create",
    "generate",
    "migrate",
    "prune",
    "suppress",
    "install",
    "pastebin",
    "record",
    "watch",
    "ui",
];
/// Variables that only say how a check runs. Any other one (`PUBLISH=1 npm test`) may make it do more.
const PLAIN_ENV: &[&str] =
    &["CI", "FORCE_COLOR", "NO_COLOR", "PYTHONDONTWRITEBYTECODE", "PYTHONPATH", "PYTHONUNBUFFERED", "RUST_BACKTRACE"];

/// How a command hands over to the one after it in a shell line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Then {
    And,
    Or,
    Pipe,
    /// `;` or a new line.
    Next,
    Background,
    #[default]
    End,
}

/// One command of a shell line: its words, unquoted, without redirections.
#[derive(Debug, Default)]
struct Part {
    words: Vec<String>,
    then: Then,
    /// It reads from or writes to a file through the shell.
    redirected: bool,
}

/// The commands of a shell line; `None` for one lair doesn't read (here-documents, subshells, command
/// substitution outside quotes), which then counts as no check at all.
fn parts(line: &str) -> Option<Vec<Part>> {
    fn end_word(part: &mut Part, word: &mut Option<String>, to_file: &mut bool) {
        match word.take() {
            Some(w) if std::mem::take(to_file) => part.redirected |= w != "/dev/null",
            Some(w) => part.words.push(w),
            None => {}
        }
    }
    let mut out: Vec<Part> = Vec::new();
    let (mut part, mut word, mut to_file) = (Part::default(), None::<String>, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let then = match c {
            '\'' | '"' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        q if q == c => break,
                        '\\' if c == '"' && !cfg!(windows) => w.push(chars.next()?),
                        other => w.push(other),
                    }
                }
                continue;
            }
            '\\' if !cfg!(windows) => {
                if let Some(next) = chars.next().filter(|&n| n != '\n') {
                    word.get_or_insert_default().push(next);
                }
                continue;
            }
            '`' | '(' | ')' => return None,
            '#' if word.is_none() => {
                while chars.next_if(|&c| c != '\n').is_some() {}
                continue;
            }
            '<' if chars.peek() == Some(&'<') => return None,
            '<' | '>' => {
                // `2>`: the digits are a file descriptor, not an argument.
                if word.as_ref().is_some_and(|w| w.chars().all(|c| c.is_ascii_digit())) {
                    word = None;
                }
                end_word(&mut part, &mut word, &mut to_file);
                chars.next_if(|&c| c == '>' || c == '|');
                to_file = true;
                if chars.next_if_eq(&'&').is_some() {
                    while chars.next_if(|&c| c.is_ascii_digit() || c == '-').is_some() {
                        to_file = false;
                    }
                }
                continue;
            }
            '&' if chars.peek() == Some(&'>') => continue,
            '&' if chars.next_if_eq(&'&').is_some() => Then::And,
            '&' => Then::Background,
            '|' if chars.next_if_eq(&'|').is_some() => Then::Or,
            '|' => {
                chars.next_if_eq(&'&');
                Then::Pipe
            }
            ';' | '\n' => Then::Next,
            c if c.is_whitespace() => {
                end_word(&mut part, &mut word, &mut to_file);
                continue;
            }
            c => {
                word.get_or_insert_default().push(c);
                continue;
            }
        };
        end_word(&mut part, &mut word, &mut to_file);
        match (part.words.is_empty(), then) {
            (true, Then::Next) => {} // a blank line, or a line break after `&&`
            (true, _) => return None,
            (false, _) => out.push(Part { then, ..std::mem::take(&mut part) }),
        }
    }
    end_word(&mut part, &mut word, &mut to_file);
    if !part.words.is_empty() {
        out.push(part);
    } else if let Some(last) = out.last_mut() {
        match last.then {
            Then::Next => last.then = Then::End,
            Then::And | Then::Or | Then::Pipe => return None,
            Then::Background | Then::End => {}
        }
    }
    Some(out)
}

/// A command that checks the work.
struct Check {
    /// Variables set for it alone (`CI=1 npm test`).
    env: Vec<String>,
    /// The tool, with its subcommand, script or target: `pytest`, `cargo test`.
    name: String,
    /// Plainly a test, lint or type check that changes nothing, so running it once more is harmless. A build
    /// or a shell script counts as a check too, but may do anything.
    repeatable: bool,
}

/// The program a word names: `.venv/bin/python3` is `python3`, `jest@29` is `jest`.
fn program(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = [".exe", ".cmd", ".bat"].iter().find_map(|e| name.strip_suffix(e)).unwrap_or(name);
    name.split_once('@').map_or(name, |(n, _)| n)
}

/// `words` from the first that is neither an option nor an option's value.
fn skip_options<'a, 'b>(words: &'b [&'a str]) -> &'b [&'a str] {
    let mut i = 0;
    while let Some(w) = words.get(i).filter(|w| w.starts_with(['-', '+'])) {
        i += if VALUED.contains(w) { 2 } else { 1 };
    }
    words.get(i..).unwrap_or_default()
}

/// Whether a script file is a test by its name: `test_core.py`, `core.test.js`, but not `latest.py`.
fn test_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_lowercase();
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s);
    ["test", "tests", "run_tests", "run-tests", "runtests"].contains(&stem)
        || stem.starts_with("test_")
        || ["_test", "-test", ".test", "_tests", "_spec", ".spec"].iter().any(|e| stem.ends_with(e))
}

/// What a package script or a make target does by its name: `Some(true)` tests, lints or type-checks,
/// `Some(false)` builds. `test:deploy` or `lint:fix` say more than that, so they are neither.
fn target(name: &str) -> Option<bool> {
    const TESTS: &[&str] =
        &["test", "tests", "check", "lint", "typecheck", "type-check", "types", "tsc", "unit-test", "unit-tests"];
    const BUILDS: &[&str] = &["build", "compile"];
    const VARIANTS: &[&str] = &["all", "ci", "e2e", "integration", "js", "once", "py", "run", "ts", "types", "unit"];
    let mut pieces = name.split([':', '-', '_']);
    let base = if TESTS.contains(&name) || BUILDS.contains(&name) { name } else { pieces.next()? };
    if base != name && !pieces.all(|p| VARIANTS.contains(&p)) {
        return None;
    }
    if TESTS.contains(&base) { Some(true) } else { BUILDS.contains(&base).then_some(false) }
}

/// The check a command runs, told by its program rather than by any word in it: `mkdir testdata`,
/// `git commit -m "fix tests"` and `python latest.py` are none.
fn check(words: &[String]) -> Option<Check> {
    let assigns = |w: &str| {
        w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_'))
    };
    let (env, command) = words.split_at(words.iter().take_while(|w| assigns(w)).count());
    let (env, all) = (env.to_vec(), command.iter().map(String::as_str).collect::<Vec<_>>());
    let python = |p: &str| p.strip_prefix("python").is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'));
    // Past what only starts another program: `npx jest`, `uv run pytest`, `python -m unittest`.
    let mut w = &all[..];
    loop {
        w = match (program(w.first()?), w.get(1).copied()) {
            ("npx" | "bunx" | "uvx", _) => skip_options(&w[1..]),
            ("npm" | "pnpm" | "yarn" | "bun", Some("exec" | "dlx" | "x"))
            | ("uv" | "poetry" | "pipenv", Some("run"))
            | ("bundle", Some("exec")) => skip_options(&w[2..]),
            ("time", _) => skip_options(&w[1..]),
            ("timeout", _) => skip_options(&w[1..]).get(1..)?,
            (p, Some(_)) if python(p) => {
                let module = w[1..].iter().position(|a| *a == "-m" || !a.starts_with('-') || *a == "-c")? + 1;
                if w[module] != "-m" {
                    break;
                }
                w.get(module + 1..)?
            }
            _ => break,
        };
    }
    let (&first, args) = w.split_first()?;
    let tool = program(first);
    let words = skip_options(args);
    let sub = words.first().copied().unwrap_or_default();
    // `node deploy.js --check` hands the option to the script.
    let leads = |option: &str| args[..args.len() - words.len()].contains(&option);
    let (name, plain) = match tool {
        "vitest" if ["list", "bench", "init"].contains(&sub) => return None,
        t if CHECKERS.contains(&t) => (t.to_owned(), true),
        t if args.contains(&"--check")
            && (FORMATTERS.contains(&t) || [("cargo", "fmt"), ("ruff", "format")].contains(&(t, sub))) =>
        {
            (format!("{t} --check"), true)
        }
        "node" if leads("--check") || leads("--test") => ("node".to_owned(), true),
        "npm" | "pnpm" | "yarn" | "bun" => {
            let script = match sub {
                "run" | "run-script" => skip_options(&words[1..]).first().copied()?,
                "t" | "tst" => "test",
                "check" if tool == "yarn" => return None, // yarn's own: whether node_modules match the lockfile
                s if tool == "npm" && s != "test" => return None,
                s => s,
            };
            let plain = target(script).or_else(|| (tool == "bun" && test_file(script)).then_some(true))?;
            (format!("{tool} {script}"), plain)
        }
        "make" | "gmake" | "just" | "gradle" | "gradlew" | "mvn" | "mvnw" => {
            // Dry runs, and runs that pass whatever fails or without the tests.
            let idle = ["-n", "-i", "-m", "--ignore-errors", "--recon"];
            if args.iter().any(|a| idle.contains(a) || a.starts_with("-DskipTests") || a.starts_with("-Dmaven.test")) {
                return None;
            }
            let (mut rest, mut targets, mut plain) = (words, Vec::new(), true);
            while let Some((&t, after)) = rest.split_first() {
                rest = skip_options(after);
                // `make -j 4 test` and `make CC=clang test` name one target, but a variable may change what it does.
                plain &= !assigns(t);
                if assigns(t) || t.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let t = if tool.starts_with("gradle") { t.rsplit(':').next().unwrap_or(t) } else { t };
                // Every target counts: `make test deploy` deploys.
                plain &= match t {
                    "all" | "package" | "verify" | "assemble" | "clean" => false,
                    t => target(t)?,
                };
                targets.push(t);
            }
            // A bare `make` runs whatever the project put first, which may be the help.
            if targets.iter().all(|t| *t == "clean") {
                return None;
            }
            (format!("{tool} {}", targets.join(" ")), plain)
        }
        t if python(t) && program(sub) == "manage.py" && words.get(1) == Some(&"test") => {
            ("manage.py test".to_owned(), true)
        }
        t if python(t) || ["node", "tsx", "ts-node", "ruby"].contains(&t) => {
            let inline = args.iter().any(|a| ["-c", "-e", "--eval", "--print"].contains(a));
            (!inline && test_file(sub)).then(|| (format!("{t} {sub}"), true))?
        }
        // A shell script named after tests is one, but may do anything else too.
        "sh" | "bash" | "zsh" if test_file(sub) && !args.contains(&"-c") => (format!("{tool} {sub}"), false),
        _ if first.contains(['/', '\\']) && !first.starts_with("/usr/") && test_file(first) => {
            (first.to_owned(), false)
        }
        t => {
            let (_, tests, builds) = SUBCOMMANDS.iter().find(|(p, ..)| *p == t)?;
            let plain = tests.contains(&sub);
            (plain || builds.contains(&sub)).then(|| (format!("{t} {sub}"), plain))?
        }
    };
    // `tsc -v` prints a version; `pytest -v` runs the tests.
    let js = ["tsc", "vue-tsc", "eslint", "jest", "vitest", "stylelint"].contains(&tool);
    if args.iter().any(|a| IDLE.contains(a) || js && *a == "-v") {
        return None;
    }
    let acts = |a: &&str| {
        let option = a.trim_start_matches('-');
        a.starts_with('-') && (["u", "w"].contains(&option) || ACTS.iter().any(|o| option.starts_with(o)))
    };
    let plain_env = |v: &String| v == "NODE_ENV=test" || v.split_once('=').is_some_and(|(k, _)| PLAIN_ENV.contains(&k));
    let repeatable = plain && !args.iter().any(acts) && env.iter().all(plain_env);
    Some(Check { env, name, repeatable })
}

/// Whether `command` runs a project's tests, linter, type checker or build (`npm test`, `pytest -q`,
/// `cargo check`…), so how it ends says something about the work.
pub fn is_check(command: &str) -> bool {
    parts(command).is_some_and(|parts| parts.iter().any(|p| check(&p.words).is_some()))
}

/// Whether `command`, still running after it printed a local address, may be a server that is up. Tests and
/// builds print such addresses too, and what matters there is how they end. In `npm run build && npm start`
/// only the last command can be the server, with what it is piped to; a closing `echo $?` is neither.
pub fn may_serve(command: &str) -> bool {
    let Some(parts) = parts(command) else { return true };
    let Some(end) = parts.iter().rposition(|p| p.words[0] != "echo") else { return false };
    let start = parts[..end].iter().rposition(|p| !matches!(p.then, Then::Pipe | Then::Or)).map_or(0, |i| i + 1);
    let last = &parts[start..=end];
    let starts = |p: &Part| p.words.iter().any(|w| matches!(w.as_str(), "dev" | "start" | "serve" | "runserver"));
    last.iter().any(starts) || !last.iter().any(|p| check(&p.words).is_some())
}

/// Whether `command` exiting 0 means its check passed. `pytest | tail` ends with tail's exit code, and
/// `npm test || true` always ends well.
pub fn passes(command: &str) -> bool {
    const KEYWORDS: &[&str] =
        &["if", "then", "else", "elif", "for", "while", "until", "do", "case", "{", "!", "function"];
    let Some(parts) = parts(command) else { return false };
    if parts.iter().any(|p| p.then == Then::Or || KEYWORDS.contains(&p.words[0].as_str())) {
        return false;
    }
    parts.iter().enumerate().any(|(i, p)| {
        (matches!(p.then, Then::And | Then::End) || p.then == Then::Pipe && pipefail(&parts))
            && parts[i + 1..].iter().all(|next| matches!(next.then, Then::And | Then::Pipe | Then::End))
            && check(&p.words).is_some()
    })
}

/// Whether `command` hands its check's output to another command, whose exit code is the one reported:
/// `pytest | grep FAILED` "fails" when every test passes.
pub fn piped(command: &str) -> bool {
    parts(command).is_some_and(|parts| {
        !pipefail(&parts) && parts.iter().any(|p| p.then == Then::Pipe && check(&p.words).is_some())
    })
}

/// Whether `set -o pipefail` makes a pipe fail with any of its commands.
fn pipefail(parts: &[Part]) -> bool {
    parts.iter().any(|p| p.words[0] == "set" && p.words.iter().any(|w| w == "pipefail"))
}

/// Whether lair may run `command` again on its own after the user approved it once: only when it is one
/// test, lint or type check and nothing else, optionally after a `cd`. Anything lair doesn't recognize
/// runs exactly as often as it was approved.
pub fn rerunnable(command: &str) -> bool {
    if command.contains(['$', '`']) {
        return false;
    }
    let parts = parts(command).unwrap_or_default();
    let run = match parts.as_slice() {
        [run] => run,
        [cd, run] if cd.then == Then::And && !cd.redirected && cd.words.len() == 2 && cd.words[0] == "cd" => run,
        _ => return false,
    };
    run.then == Then::End && !run.redirected && check(&run.words).is_some_and(|c| c.repeatable)
}

/// `N` from the `[exit code N]` a command's report starts with.
pub fn exit_code(output: &str) -> Option<i32> {
    let rest = output.trim_start().strip_prefix("[exit code ")?;
    rest.split(']').next()?.parse().ok()
}

/// Whether a failed check never got to check anything: its runner isn't installed, or its folder isn't
/// there. That is no verdict on the work, and the model goes on to run the check another way.
pub fn never_ran(command: &str, output: &str) -> bool {
    matches!(exit_code(output), Some(126 | 127))
        || output.lines().any(|l| {
            // `python3: No module named pytest`; a missing import of the project itself is quoted.
            let runner = l.split_once(": No module named ").map(|(_, m)| m).filter(|m| !m.starts_with('\''));
            runner.is_some_and(|m| command.contains(&format!("-m {m}")))
                || command.starts_with("cd ")
                    && l.contains("cd: ")
                    && (l.contains("No such file") || l.contains("can't cd"))
                || l.contains("Illegal option -o pipefail")
                || cfg!(windows) && l.contains("is not recognized as")
        })
}

/// Whether a failed check only failed to find the test it was pointed at (a mistyped file or module).
pub fn missing_target(command: &str, output: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    output.lines().any(|l| {
        // unittest reports a module it can't import as one error; any other failure is a real one.
        let module = l.split_once("No module named '").and_then(|(_, m)| m.split_once('\'')).map(|(m, _)| m);
        l.strip_prefix("ERROR: file or directory not found: ").is_some_and(|f| words.contains(&f.trim()))
            || output.contains("FAILED (errors=1)")
                && module.is_some_and(|m| words.iter().any(|w| *w == m || w.starts_with(&format!("{m}."))))
    })
}

/// Whether two commands run the same checker in the same folder, whatever they point it at.
pub fn same_runner(a: &str, b: &str) -> bool {
    let only = |command: &str| {
        let parts = parts(command)?;
        let dirs: Vec<String> = parts.iter().filter(|p| p.words[0] == "cd").map(|p| p.words[1..].join(" ")).collect();
        let mut checks = parts.iter().filter_map(|p| check(&p.words));
        let one = checks.next().filter(|_| checks.next().is_none())?;
        Some((dirs, one.env, one.name))
    };
    only(a).is_some_and(|a| Some(a) == only(b))
}

/// Output of a test command that ran nothing real (`npm init`'s placeholder): not a check to hold on to.
pub fn no_tests(output: &str) -> bool {
    let lower = output.to_lowercase();
    ["no test specified", "ran 0 tests", "no tests ran", "no tests found", "collected 0 items"]
        .iter()
        .any(|s| lower.contains(s))
}

/// A check lair picked that says nothing about the work: it ran too long, or found no tests to run.
pub fn no_verdict(output: &str) -> bool {
    output.starts_with("[stopped after") || output.contains("NO TESTS RAN") || output.contains("no tests ran")
}

/// Plain documentation: changing it can't break a check. Not `requirements.txt` and the like.
pub fn doc_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_lowercase();
    let (stem, ext) = name.rsplit_once('.').unwrap_or((&name, ""));
    match ext {
        "md" | "rst" | "adoc" => true,
        "txt" => !["requirements", "constraints", "cmakelists"].iter().any(|s| stem.contains(s)),
        "" => ["license", "notice", "authors"].iter().any(|s| stem.starts_with(s)),
        _ => false,
    }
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
    fn a_check_is_told_by_the_program_it_runs() {
        for c in [
            "CI=1 npm run test:unit",
            "npm --prefix web test -- --silent",
            "npx -y vitest run",
            "uv run pytest -q 2>&1",
            ".venv/bin/python -m unittest discover -s tests",
            "timeout 60 python3 tests/test_core.py",
            "node test.js",
            "cargo fmt --check",
            "make -j 4 -C lib test",
            "./gradlew :app:check",
            "npm run build",
            "cargo build --release",
            "./run_tests.sh",
            "echo hi; pytest | tail -5",
            "python manage.py test",
        ] {
            assert!(is_check(c), "{c}");
        }
        for c in [
            "mkdir -p fixtures/testdata",
            "rm -rf build",
            "git commit -m 'fix tests'",
            "git commit -m \"x; npm test\"",
            "python3 latest.py",
            "make deploy",
            "make",
            "make test deploy",
            "npm run test:deploy",
            "npx lint-staged",
            "node deploy.js --check",
            "cargo run -- --check",
            "pytest --version",
            "npx tsc -v",
            "cargo test --no-run",
            "test -f a.txt",
            "cat > run.sh <<EOF\nnpm test\nEOF",
            "echo done # npm test",
            "git push origin test-branch",
        ] {
            assert!(!is_check(c), "{c}");
        }
    }

    #[test]
    fn a_pass_counts_only_when_the_exit_code_is_the_checks() {
        for c in [
            "npm test",
            "cd app && npm test && echo ok | cat",
            "pytest -q > out.txt 2>&1",
            "source .venv/bin/activate; pytest;",
            "npm test &&\n npm run lint",
            "set -o pipefail; pytest 2>&1 | tail -5",
        ] {
            assert!(passes(c), "{c}");
        }
        for c in [
            "python3 -m unittest checks 2>&1 | tail -5",
            "npm test || true",
            "npm test; echo done",
            "npm test &",
            "true || npm test",
            "if false; then\nnpm test\nfi",
            "npm test && ls; true",
        ] {
            assert!(!passes(c), "{c}");
        }
        assert!(piped("pytest -q 2>&1 | grep FAILED") && !piped("pytest -q && ls | tail"));
    }

    #[test]
    fn only_a_plain_check_may_be_run_again_unasked() {
        for c in [
            "npm test",
            "cd app && cargo check",
            "python3 -m pytest -q tests/test_a.py 2>&1",
            "PYTHONPATH=. python3 -m unittest",
            "npx tsc --noEmit",
            "go vet ./...",
            "make test",
            "node test.js",
            "npm run lint",
        ] {
            assert!(rerunnable(c), "{c}");
        }
        for c in [
            "make deploy",
            "make",
            "make test deploy",
            "git push origin test-branch",
            "npm test && npm publish",
            "npm test; npm publish",
            "npm test\nnpm publish",
            "npm test & npm publish",
            "npm test | tee log",
            "npm test > log",
            "npm test $(npm publish)",
            "npm test `npm publish`",
            "npm publish && npm test",
            "cd $(npm publish) && npm test",
            "PUBLISH=1 npm test",
            "make test PUBLISH=1",
            "rm -rf build",
            "npm run build",
            "npm run test:deploy",
            "npm run lint:fix",
            "npx eslint --fix .",
            "jest -u",
            "cargo clippy --fix",
            "ruff check --add-noqa",
            "pytest --pastebin=all",
            "bash -c 'npm test'",
            "./test.sh",
            "npm exec -- deploy-test",
            "python3 -c 'import test'",
            "",
        ] {
            assert!(!rerunnable(c), "{c}");
        }
    }

    #[test]
    fn checks_that_could_not_start_or_find_their_target_are_told_from_failures() {
        let no_pytest = "[exit code 1]\n\n[stderr]\n/usr/bin/python3: No module named pytest";
        assert!(never_ran("python3 -m pytest -q", no_pytest));
        assert!(never_ran("npm test", "[exit code 127]\nsh: 1: vitest: not found"));
        assert!(never_ran(
            "cd ap && npm test",
            "[exit code 1]\n\n[stderr]\nsh: line 1: cd: ap: No such file or directory"
        ));
        let import = "[exit code 1]\nModuleNotFoundError: No module named 'flask'\nFAILED (errors=1)";
        assert!(!never_ran("python3 -m unittest", import), "the project's own import is a failure");

        let typo = "[exit code 1]\nModuleNotFoundError: No module named 'cheks'\nFAILED (errors=1)";
        assert!(missing_target("python3 -m unittest cheks", typo) && !missing_target("python3 -m unittest", typo));
        assert!(!missing_target("python3 -m unittest checks", import));
        assert!(missing_target("pytest tets/", "[exit code 4]\nERROR: file or directory not found: tets/"));
        assert!(same_runner("python3 -m unittest cheks", ".venv/bin/python -m unittest checks -v"));
        assert!(!same_runner("cd a && pytest", "cd b && pytest") && !same_runner("cargo test", "cargo check"));
        assert!(doc_file("docs/a.md") && doc_file("LICENSE-MIT") && !doc_file("requirements-dev.txt"));
        assert!(!doc_file("data.yaml") && !doc_file("Makefile") && !doc_file("license.py"));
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
