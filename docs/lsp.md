# Language-server diagnostics

In agent mode, every successful `write_file` and `edit_file` is checked by the language server for that file's language, when one is installed. Its errors come back with the tool result, so the model sees what is broken while the file is still fresh, before it runs anything:

```
src/main.rs edited at line 12
[lsp] rust-analyzer: 2 errors in src/main.rs (1 new with this change)
src/main.rs:12:18: error[E0308]: mismatched types (new)
    11|     let total = items.len();
>   12|     let x: u32 = "a";
    13|     println!("{x}");
```

- Only errors are reported unless warnings are turned on (below).
- When lair already knew what the server said about the file, problems the edit introduced are marked `(new)` and the header says how many it fixed.
- A clean file says so: `[lsp] clangd: no errors in a.c`. That counts as evidence too.
- The TUI tool line and the desktop app's tool card show the count (`· 2 errors`).

## Servers

lair looks on `PATH` for the first of these, per language:

| Language | Files | Servers tried |
|---|---|---|
| `rust` | `.rs` | `rust-analyzer` |
| `typescript` | `.ts .tsx .mts .cts .js .jsx .mjs .cjs` | `typescript-language-server --stdio`, `vtsls --stdio` |
| `python` | `.py .pyi` | `basedpyright-langserver --stdio`, `pyright-langserver --stdio`, `pylsp` |
| `go` | `.go` | `gopls` |
| `c` | `.c .h .cc .cpp .cxx .hpp .hh .hxx` | `clangd` |

A server starts the first time the agent edits a file of its language in a workspace, is initialized once, stays up for the session, and gets `shutdown`/`exit` when lair exits. With no server installed nothing starts and nothing waits.

## Timing

A write waits at most 2.5 s for the server's verdict (a further 0.3 s if a second report follows the first). Slow servers are expected: rust-analyzer indexes a project before it reports, and runs `cargo check` on save. Whatever arrives after the write's result, or changes later, comes with the next tool step's result, marked `(reported after the change)`. A server still starting says so instead of making the step wait.

Servers that offer pull diagnostics (`textDocument/diagnostic`) are asked directly; the others are read from `publishDiagnostics`.

## The `diagnostics` tool

A read-only tool the model can call:

- `{"path": "src/app.ts"}`: the errors in that file, starting its server if needed (waits up to 10 s).
- `{}`: every error the running servers have reported in the workspace. rust-analyzer and gopls report files that were never opened; TypeScript and Python servers report only files that were opened.

It is offered only when at least one language server is installed and not turned off.

## Settings

`lsp` in the settings (`PATCH /lair/v1/settings`):

```json
{
  "lsp": {
    "warnings": true,
    "servers": { "python": "pylsp", "c": "/opt/llvm/bin/clangd --background-index", "rust": "off" }
  }
}
```

- `servers`: a command line per language, in place of the one found on `PATH`, or `"off"`.
- `warnings`: report warnings too.
- `off`: no language server runs at all.

A setting changed while a server runs applies once lair restarts.

## Sandbox

Language servers run inside the same OS sandbox as `run_command` (see [security.md](security.md)). They read the whole workspace and some build it (rust-analyzer runs `cargo check`, which runs build scripts and proc macros), so they get the same limits: writes only in the workspace, `/tmp` and package caches, and in `strict` mode no network. If strict mode has no sandbox available, no server starts. A server talks to lair over stdin/stdout only; nothing leaves the machine.

In `strict` mode a server can't download what the project needs (crates, Go modules), so it may report missing dependencies until they are installed.
