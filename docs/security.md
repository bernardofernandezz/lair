# Security & Privacy Architecture

lair is built to run local LLMs on hardware you own with transparent security boundaries, zero telemetry, and explicit human control over every action an agent takes.

---

## 1. Zero-Telemetry Guarantee

**lair collects zero telemetry.** There are no analytics SDKs, crash reporters, usage pings, automatic update checks, or third-party scripts in either the Rust server (`src/`) or the embedded React web UI (`web/src/`).

- All web assets—including JavaScript, CSS, Three.js, and fonts (`@fontsource-variable/bricolage-grotesque`)—are compiled into `web/dist` and embedded directly in the `lair` binary via `rust-embed`. Opening the UI makes zero requests to external CDNs.
- Conversations, full-text indexes, semantic memory chunks, embeddings, and speed benchmarks are stored locally in SQLite (`<data>/lair.db`).
- Model inference and hardware probing happen entirely on your machine. Even when lair ranks Hugging Face models for your hardware, it fetches public catalog listings and evaluates fit locally—your hardware specs are never sent to Hugging Face.

### Complete Outbound Network Audit

Every outbound network call present in `src/` and `web/src/` is listed below. Nothing else leaves the machine.

| Destination | Source file(s) | When it triggers | Data sent | How to disable |
| --- | --- | --- | --- | --- |
| **Hugging Face** (`https://huggingface.co`, or the mirror in `HF_ENDPOINT` / `--hf-endpoint`, which then replaces it for every request) | `src/hub.rs`, `src/download.rs` | First run when the models folder is empty and `LAIR_DEFAULT_MODEL` is not `""`; `lair pull <repo>`; opening **Settings → Models** (`/lair/v1/hub/*`); `/api/pull` | `User-Agent: lair/<version>`, search query or repo path; `Authorization: Bearer <HF_TOKEN>` **only** if set and only to URLs under the endpoint in use, `https://huggingface.co/...` by default (`hub::is_hf`); a mirror you set receives the token, so only set one you trust | Set `LAIR_DEFAULT_MODEL=""` (`--default-model ""`), place `.gguf` files in `<data>/models` (or pass `-m`), and avoid catalog/pull endpoints |
| **Direct `.gguf` URL** | `src/download.rs` | Explicitly running `lair pull https://.../*.gguf` or setting `LAIR_DEFAULT_MODEL=<url>` with an empty models folder | `GET` request (with `Range` for resume); `HF_TOKEN` is never sent to non-Hugging Face hosts | Do not pass a URL to `lair pull` or `LAIR_DEFAULT_MODEL` |
| **GitHub Releases** (`https://github.com/bernardofernandezz/lair/releases/...`) | `src/update.rs` | **Only** when you explicitly run `lair update` (or `lair self-update`); never runs on startup or in the background | `HEAD /releases/latest`, `GET SHA256SUMS`, `GET <asset>.tar.gz` | Do not run `lair update` |
| **User-configured SearXNG** (`<searxng>/search`) | `src/agent/tools.rs` (`web_search`) | Only when `LAIR_SEARXNG` / `--searxng` / Settings `searxng` is set, agent mode is enabled, the model invokes `web_search`, **and** you approve the call | Search query (`q`, `format=json`) sent to your SearXNG URL | Leave `searxng` unset (default); `web_search` is not offered to the model |
| **Arbitrary HTTP(S) page** | `src/agent/tools.rs` (`fetch_url`) | Only in agent mode when the model calls `fetch_url` with an `http://` or `https://` URL **and** you approve the call | `GET <url>` (response capped at 2 MiB) | Deny `fetch_url` approvals, or leave agent mode off |
| **Skill install URL & optional skills index** | `src/skills/install.rs`, `src/server/native.rs` | Clicking **Install from a link** (`POST /lair/v1/skills/install`, including GitHub archives from `codeload.github.com`), or loading a user-configured `--skills-index` (`GET /lair/v1/skills/index`) | `GET` for the specified `.zip`, folder (`SKILL.md`, or legacy `skill.json` + `prompt.md`), or index JSON (strictly size-capped; only those text files are read, nothing is executed) | Leave `skillsIndex` unset (default: no index) and create/upload skills locally |
| **Tailscale daemon & peer lair nodes** | `src/peers.rs`, `src/server/native.rs` (`on_node`), `src/download.rs` (`pull --node`) | If `--tailscale-socket` exists, queries local `tailscaled` over its Unix socket (named pipe `\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled` on Windows) (`status`, `whois`) and probes online tailnet peers at `http://<peer>:<port>/lair/v1/node` every 60 s; also probes manually configured `--peer` entries; sends `/lair/v1/generate` or forwards `/lair/v1/hub/*` / `/lair/v1/models*` only when you select a discovered peer | Node discovery, generation prompts for `model@peer` you selected, or model management commands forwarded to a discovered peer (arbitrary hosts cannot be targeted) | Leave `peers` empty and ensure no Tailscale socket is mounted/present (or point `--tailscale-socket` at a nonexistent path) |
| **Local network (mDNS) & paired lair nodes** | `src/lan.rs`, `src/server/pair.rs`, `src/peers.rs` | **Only** with `lair serve --lan` (`LAIR_LAN`): announces `_lair._tcp.local.` and browses for it on UDP 5353 (multicast `224.0.0.251` / `ff02::fb`, link-local only). `lair pair <code> <node>` sends one `POST /lair/v1/pair/accept` to the node you name. Nodes paired earlier (`<data>/paired.json`) are probed every 60 s at `http://<addr>/lair/v1/node` whether or not `--lan` is on | mDNS: this node's name, port and lair version. Pairing: the one-time code, this node's name and port. Afterwards, the same as a tailnet peer, with the pair's secret as `Authorization: Bearer` | Leave `--lan` off and run `lair pair --forget <node>` (or **Forget** in Settings → Machines) for every paired node (or delete `<data>/paired.json`) |
| **Remote tasks to your own machines** | `src/remote.rs`, `src/worktree.rs` | **Only** when you start a task with `@machine` (`lair task @desk …`, `/task @desk …`, a GUI task whose prompt starts with `@desk`), or `/best` spreads attempts to a peer that said it takes tasks (off on every node unless its user turned it on) | A snapshot of the repository: HEAD's files as a git bundle **without history**, plus the uncommitted diff of tracked files, the prompt, an optional verify command and model name; capped at 64 MB. The peer sends back its steps and the diff | Leave "Accept tasks from my other machines" off on your nodes (the default); don't target `@machine` |
| **Web UI (`web/src/`)** | `web/src/api.ts`, `web/src/scene/assets.ts` | Browser interaction with lair | Same-origin relative paths (`/lair/v1/*`, `/v1/*`) only — **zero** external hosts | N/A (local server only) |

> **Note on MCP servers (`<data>/mcp.json`):** lair itself makes no network requests for MCP servers; it only launches the local commands you list in `mcp.json` and talks over stdio JSON-RPC. Any third-party MCP server you configure runs as its own process and may access the network on its own. Every MCP tool call asks for your explicit approval before running.

### Running 100% Air-Gapped / Offline

To run lair with zero outbound network attempts:

```bash
# Place one or more .gguf models in /path/to/models beforehand, then:
LAIR_DEFAULT_MODEL="" lair serve \
  --models /path/to/models \
  --tailscale-socket /nonexistent
```

Leave `--searxng`, `--skills-index`, and `--peer` unset. lair starts offline, serves the embedded web UI and all three local APIs (`/v1`, `/api`, `/lair/v1`), and never touches the network.

---

## 2. Agent Sandbox & Approvals

When agent mode is enabled, lair enforces defense-in-depth across three layers: path jailing, human-in-the-loop approvals, and OS-level command sandboxing.

### Workspace Path Jail (`src/jail.rs`)

Every built-in file tool (`list_dir`, `read_file`, `write_file`, `edit_file`, `delete_file`) and workspace asset resolver validates paths through `src/jail.rs`:

- **Relative paths only:** empty paths, absolute paths, drive prefixes, NUL bytes, and parent traversal (`..`) are rejected lexically before touching the filesystem.
- **Canonicalization & symlink escape prevention:**
  - `jail::existing` canonicalizes both the workspace root and the target path and verifies `path.starts_with(&root)`, blocking symlinks that point outside the workspace.
  - `jail::creatable` walks up to the nearest existing ancestor, canonicalizes it to verify it stays inside the canonical workspace root, and rejects dangling or existing symlinks targeting paths outside the root.

### Tool Approval Tiers

Tools that only read local state run without interrupting the conversation. Every tool that modifies files, runs shell commands, accesses the network, modifies skills, or invokes third-party MCP code pauses and presents the exact arguments in the UI until you choose **Allow once**, **Allow for this chat**, or **Deny** (requests time out and auto-deny after 10 minutes, and withdraw immediately if the client disconnects).

| Tool(s) | Scope | Requires approval |
| --- | --- | :---: |
| `list_dir`, `read_file` | Read files inside the workspace jail | No |
| `search_conversations`, `read_conversation`, `search_memory` | Read local SQLite chats and indexed workspace passages | No |
| `update_plan`, `list_skills` | Checklist state / list installed skills | No |
| `write_file`, `edit_file`, `delete_file` | Create, modify, or delete files inside the workspace jail | **Yes** |
| `save_skill` | Create or overwrite a prompt skill in `<data>/skills` | **Yes** |
| `web_search`, `fetch_url` | Query configured SearXNG or fetch a web page (2 MiB cap) | **Yes** |
| `run_command` | Execute a command in the workspace (60 s timeout, OS-sandboxed) | **Yes** |
| `mcp__<server>__<tool>` | Any tool exposed by an MCP server in `<data>/mcp.json` | **Yes** |

**Commands lair repeats without asking.** One approval is one run. The exception is a check that failed: lair runs it again after an edit and before the answer stands, but only if the command is nothing more than one recognized test runner, linter or type checker (`rerunnable` in `src/agent/evidence.rs`). Chained commands, redirections, builds, unknown programs and options that change files are never repeated. lair also runs your `verify` command, or the project's own test or type-check command, after the agent changes files. All of these run in the sandbox below and are in `lair audit` as `verify`.

### OS-Level Command Sandboxing (`src/agent/sandbox.rs`)

Approved `run_command` executions are wrapped in an OS-level sandbox according to the `sandbox` setting (`auto` by default, configurable via `PATCH /lair/v1/settings` or `--sandbox` as `auto`, `strict`, or `off`). `/lair/v1/settings` reports the live state under `system.sandbox` (`mode`, `active`, `backend`, `detail`) so clients and the UI can verify whether isolation is active.

The language servers the agent starts for diagnostics after each edit (see [lsp.md](lsp.md)) run under the same sandbox and mode: they read the workspace and may build it, so in `strict` mode they get no network either.

| Mode | Behavior |
| --- | --- |
| `auto` *(default)* | Uses the detected OS sandbox (`bubblewrap` on Linux, `seatbelt` on macOS) with writes confined to the workspace, `/tmp` and package-manager download caches, and **network on**, so the agent can install dependencies and test the servers it starts. Falls back cleanly to the plain shell if no working backend is available. |
| `strict` | Same confinement with the **network cut off**, or refuses to execute `run_command` with an actionable error if no backend is available. |
| `off` | Disables OS sandboxing and runs commands directly in `sh` (Unix) or `powershell` (Windows). |

In every mode, the agent's commands, the verify command and language servers don't get `GH_TOKEN`, `GITHUB_TOKEN`, `HF_TOKEN`, `LAIR_TOKEN`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY` or `GOOGLE_API_KEY` from lair's environment. Other variables pass through. Without an active OS sandbox (`off`, Windows, or Linux without a working `bwrap`) that is tidiness, not a wall: a command runs as your user and could read them from the lair process itself. `!command` in the TUI is yours, not the agent's, and keeps them all.

#### Platform Backends

- **Linux — `bubblewrap` (`bwrap`):**
  - Detected once at runtime by probing `bwrap` with the actual isolation flags. If `bwrap` is missing, or if unprivileged user/network namespaces are blocked (for example inside an unprivileged container or under restrictive AppArmor policies), detection cleanly reports unavailable so `auto` does not break and `strict` fails closed.
  - Invoked with:
    `bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --bind <ws> <ws> --chdir <ws> [--bind-try <cache> <cache>]… [--unshare-net] --unshare-pid --die-with-parent --new-session -- sh -c <cmd>`
  - Caches (bound only if they exist): `~/.npm`, `~/.cache`, `~/.cargo/registry`, `~/.cargo/git`, `~/.bun/install/cache`, `~/go/pkg/mod`, `~/.m2/repository`, `~/.gradle/caches`, `~/.local/share/pnpm/store`, `~/.yarn/berry`. Never folders on `PATH` such as `~/.cargo/bin`: when a cache holds one (`~/.cache/lm-studio/bin`), only the cache's other folders are bound.
  - Guarantees: root filesystem is read-only; only the canonical workspace, a fresh ephemeral `/tmp` and those caches are writable; in `strict` mode outbound network is cut off in an isolated network namespace (`--unshare-net`); each command gets its own PID namespace, so stopping it (timeout, `stop_process`, lair exiting) stops everything it started (`--unshare-pid`, `--die-with-parent`); terminal injection via `TIOCSTI` is blocked (`--new-session`).
- **macOS — Seatbelt (`/usr/bin/sandbox-exec`):**
  - Invoked with a generated SBPL profile (`(version 1) (allow default) (deny file-write*) (allow file-write* (subpath "<ws>") (subpath "/tmp") (subpath "/private/tmp") (subpath "/dev/null") (subpath "/dev/tty") <caches>) [(deny network-outbound)]`), with path quotes/backslashes escaped and the workspace canonicalized so `/tmp` and `/var` symlinks match kernel real paths.
  - Guarantees: writes are restricted to the workspace, `/tmp`, `/private/tmp`, `/dev/null`, `/dev/tty` and the package caches listed above; in `strict` mode outbound network connections are denied.
- **Docker:**
  - Running lair via `compose.yaml` isolates the entire process inside a container with only the models directory and data volume mounted (and `init: true` to reap child processes). Inside unprivileged Docker containers where nested user namespaces are disabled, the container boundary itself provides filesystem isolation; set `sandbox: "auto"` (or `"off"`) inside Docker unless running with user-namespace support.
- **Windows & hosts without `bwrap`:**
  - **Honest limitation:** Windows has no built-in equivalent to `bwrap`/`sandbox-exec` for arbitrary PowerShell commands, and minimal Linux installs may not include `bubblewrap` (`apt install bubblewrap` / `pacman -S bubblewrap`). When `system.sandbox.active` is `false`, `run_command` runs directly as your user. Review every command carefully before approving it, set `sandbox` to `strict` to fail closed, or run lair inside Docker.

> **Read-access caveat:** Both `bwrap --ro-bind / /` and macOS Seatbelt's `(allow default)` allow reading system binaries and user-readable files on disk so normal shell tools (`git`, `python`, `cargo`, etc.) work. Because stdout is returned to the model, never approve commands that print sensitive files (such as `~/.ssh` or `.env` secrets) unless you intend to share them with the model. For full read isolation from your home directory, run lair in Docker.

---

## 3. Network & Authentication Trust Model

- **Localhost-only by default:** `lair serve` binds to `127.0.0.1:8080`. If you bind to a non-loopback address (`--host 0.0.0.0`) without `--token` / `LAIR_TOKEN`, lair prints a prominent startup warning. Always place TLS/HTTPS in front when exposing lair beyond localhost or a Tailnet.
- **Token authentication (`LAIR_TOKEN` / `--token`):**
  - Every API route (`/v1/*`, `/api/*`, `/lair/v1/*`) passes through the `require_token` middleware (`src/server/mod.rs`).
  - Accepts `Authorization: Bearer <token>` (OpenAI, Ollama, native UI) and `x-api-key: <token>` (Anthropic SDKs).
  - Tokens are compared in **constant time** (`constant_time_eq`) to prevent timing side-channels.
  - **Scoped asset cookie:** `POST /v1/session` exchanges a verified token for a `lair_asset` cookie set with `HttpOnly; SameSite=Strict; Path=/v1/assets; Max-Age=604800` so browser `<img>` and GLTF texture loads can authenticate without exposing the token to JavaScript or other routes.
- **Websites can't call lair:**
  - A page you visit could ask your browser to call `http://127.0.0.1:8080`: to run your models, read your chats or spend a cloud key. So without a token, every API route answers 403, with no CORS headers, to a request whose `Origin` is a website's (`null` included).
  - What has no website behind it works as before: SDKs, curl, Ollama clients and servers such as Open WebUI's backend (they send no `Origin`), web apps on this machine (`http://localhost:…`, `http://127.0.0.1:…`), browser extensions, and desktop apps.
  - lair's own UI works at any IP address, at a single-word or private name (`desk`, `desk.tail1234.ts.net`, `nas.local`, and `.lan`, `.home`, `.internal`, `.home.arpa`), and behind an HTTPS proxy at any name. At a public name over plain `http://` it is refused: lair can't tell that from a website that pointed its own name at your machine (DNS rebinding). For the same reason a client without an `Origin` (curl, an SDK) needs the token when it reaches lair at a public name.
  - To let in anything else, such as a web app on another machine, start lair with `--token` and give that app the token. With a token set, the token decides and the `Origin` doesn't matter; a website open on a trusted tailnet or paired machine still needs it.
- **Cloud keys need this machine or the token:** a caller let in only as a tailnet machine or a paired node, or because the server has no token, can't see or run the cloud models you added ([providers.md](providers.md)), in any API. That includes turns in a conversation already on a cloud model, and hybrid routing. A proxy running on this machine (`tailscale serve`, Caddy, nginx) makes every request it passes on look like this machine's; set a token if others can reach it.
- **Settings only this machine can change:** those that run commands, loosen confinement or send prompts elsewhere (`acceptRemoteTasks`, `sandbox`, `verify`, `lsp`, `providers`, `router`, `frontier`, `offline`, `trustTailnet`). `PATCH /lair/v1/settings` answers 403 to them from any other address, token or not.
- **Tailscale peer verification (`trustTailnet`):**
  - When `trustTailnet` is enabled (default `true`) and `tailscaled`'s Unix socket (named pipe on Windows) is available, incoming connections from Tailscale IP ranges (`100.64.0.0/10` and `fd7a:115c:a1e0::/48`) are verified via `tailscaled`'s local `whois` API (`src/peers.rs`, cached for 5 minutes). Only verified nodes belonging to your Tailnet bypass `LAIR_TOKEN`; disabling `trustTailnet` in Settings forces token verification for Tailnet peers too.
- **LAN discovery & pairing (`--lan`, opt-in):**
  - For machines without Tailscale. `lair serve --lan` listens on every interface (`0.0.0.0` unless `--host` names another non-loopback address), announces this node as `_lair._tcp` over mDNS, and lists the lair nodes it sees there (`src/lan.rs`).
  - **Discovery never grants trust.** A node seen over mDNS is not used until it is paired, and `--lan` *tightens* access: every request from another machine then needs `LAIR_TOKEN`, a pairing secret, or `whois`-verified tailnet membership, even when no token is set. Requests from this machine (loopback) stay open unless a token is set, as before.
  - **Pairing:** `lair pair` on node A asks A's own server (loopback, or with `LAIR_TOKEN`) for a six-digit code from the OS CSPRNG (`getrandom`). It is valid for 5 minutes, used up by the first correct entry, and burned after 5 wrong ones; a new code replaces the old one. After 20 wrong guesses across all codes, pairing is locked for 10 minutes, so issuing fresh codes doesn't buy endless guesses. `POST /lair/v1/pair/code` requires a JSON body, so a web page in your browser can't issue codes (a cross-site JSON POST needs a CORS preflight, which `/lair/v1` never grants). `lair pair <code> <A>` on node B makes B's server send the code, B's name and port to `POST /lair/v1/pair/accept` on A, the only API route open without credentials. A compares the code in constant time, then answers with a new 256-bit secret; both store it in `<data>/paired.json` (mode `0600` on Unix) and never log it. Each node keeps the other's address as it was at pairing (the IP that connected, or that answered), sends the secret only there, and accepts the secret only from that IP: a host that announces a paired node's name over mDNS gets nothing, and a leaked secret is useless from another address. A node whose address changes (DHCP) must be paired again; reserve its address in the router.
  - **Afterwards** each node sends the secret as `Authorization: Bearer` on its requests to the other (discovery probes, `model@node` generations, `?node=` forwarding). The server checks it in constant time against every paired secret and then treats the request like one from a `whois`-verified tailnet machine, with full API access except to cloud models. `lair pair --forget <node>` (`DELETE /lair/v1/pair/{name}`) revokes that node's secret on this node at once. **Settings → Machines** in the web UI does the same through the same token-guarded routes (`POST /lair/v1/pair/code`, `POST /lair/v1/pair`, `DELETE /lair/v1/pair/{name}`), plus `GET /lair/v1/pair`, which lists the nodes seen on the LAN and the paired ones by name and address and never returns a secret.
  - **What it does not protect against:** lair speaks plain HTTP. On the LAN, unlike over Tailscale's WireGuard, the code, the secret and every prompt and reply travel unencrypted, so anyone who can sniff the network can capture them, and anyone who can spoof a paired node's IP address there can receive its secret. That is no weaker than today's `--host 0.0.0.0 --token`, whose token travels the same way, and stronger than `--host 0.0.0.0` without one. Use `--lan` only on a network you trust (a home LAN, not café Wi-Fi), and prefer Tailscale whenever the network is shared. Anyone on the LAN can also burn a showing code with 5 wrong guesses, or lock pairing for 10 minutes with 20; show a new one later.
- **No server-side image fetching (SSRF prevention):**
  - All chat APIs (`/v1/chat/completions`, `/v1/messages`, `/api/chat`) explicitly refuse `http://` and `https://` image URLs (`src/server/core.rs`). Images must be passed inline as base64 or `data:image/...;base64,...` URLs, and temporary decoded files are deleted automatically when the generation drops.
- **Attachment sandboxing:**
  - Uploaded attachments served at `/lair/v1/files/{id}` are returned with `Content-Security-Policy: default-src 'none'; sandbox` and `X-Content-Type-Options: nosniff` so uploaded files cannot execute scripts in the origin of the web UI.
- **Secret handling:**
  - `hfToken` is redacted to a boolean `true` in `GET /lair/v1/settings`, never echoed back over the API, and only attached as a bearer token on requests whose URL passes `hub::is_hf` (under the Hub endpoint: `https://huggingface.co/...`, or `HF_ENDPOINT`).

### Remote tasks: running the agent on another of your machines

`lair task @desk <prompt>` and `/best` can run an agent turn on another lair node (`src/remote.rs`). The receiving node gets a snapshot of the repository, runs the agent with its own model in a temporary folder, streams the steps back and returns a diff, which the asking node applies only when you say so (`lair task apply`, **Apply** in the Tasks panel, `/best apply`).

**What a node that accepts tasks exposes.** Running a task means running an agent with every tool allowed and a verify command chosen by the asking node: in effect, *commands chosen by another machine run on this one*. So taking tasks is guarded four ways:

1. **Off by default.** A node takes tasks only when its own user turns on **Settings → Machines → Accept tasks from my other machines** or starts it with `--accept-remote-tasks` (`LAIR_ACCEPT_REMOTE_TASKS`). The setting can be changed only from that machine (`PATCH /lair/v1/settings` refuses `acceptRemoteTasks` from any other address), so a peer can't open another node to its tasks. A node says whether it takes tasks in `GET /lair/v1/node` (`tasks`), which is how the asking side knows where it may send them.
2. **Only from machines it already trusts.** `POST /lair/v1/remote/run` checks the caller itself, whatever `--token` and `--lan` say about the rest of the API: this machine (loopback), a `whois`-verified machine of your tailnet (unless `trustTailnet` is off), a paired LAN node's secret from its paired address, or the server's token. A request from anyone else is refused with 401, even on a server started without a token.
3. **Only with its sandbox working.** A node refuses tasks unless its command sandbox is active (`sandbox` not `off`, and bubblewrap on Linux or Seatbelt on macOS present). The agent's commands and the verify command then run confined like any agent command there: writes limited to the task's temporary folder, a fresh `/tmp` and the package caches, see [OS-Level Command Sandboxing](#os-level-command-sandboxing-srcagentsandboxrs). Windows has no backend yet, so a Windows node never takes tasks. File tools stay inside the task's folder through the path jail; the workspace prefix the asker sends must be a plain relative path.
4. **Nothing stays behind.** The snapshot is capped at 64 MB, unpacked into a fresh `lair-remote-<id>` folder in the temp directory, and that folder is removed when the run ends, fails, or the asking node disconnects (which also stops the generation). The run is saved as a conversation titled `remote task: …` and its tool calls go to `<data>/audit.jsonl`, so the receiving machine's user can see what ran.

**What leaves the asking machine.** Only HEAD's tree (a fresh, parentless commit bundled under a temporary ref that is deleted at once: no history, no other branches) and the uncommitted diff of tracked files; untracked files stay. It travels like any peer traffic, counted under `peers` in the egress meter, and is allowed in airplane mode because your peers are your own machines. Over Tailscale it is encrypted by WireGuard; over a paired LAN it is plain HTTP, with the caveats above.

**What this does not protect against.** A machine you trust that is compromised can use every node that accepts tasks to run commands in their sandboxes (with network access unless their sandbox is `strict`) and to spend their compute. The sandbox confines writes, not reads: those commands can read whatever the receiving user can (home folder, keys), and in `auto` mode reach the network, so they could send it elsewhere. It already had API access to those nodes; accepting tasks adds unattended command execution. Turn it on only on machines whose trusted peers you would let run commands, and prefer `strict` sandboxing there. A diff that comes back is applied only after you review it, and is refused, changing nothing, if it doesn't apply cleanly to the checkout as it is now.

---

## 4. Supply Chain & Integrity

### Hugging Face Model Verification

- Every download from a Hugging Face repo (`lair pull owner/repo`, Settings → Models, `/api/pull`) reads the 64-character SHA-256 LFS `oid` from the Hugging Face tree API (`src/hub.rs`), writes bytes to `<file>.part`, computes the full SHA-256 digest on disk (`src/download.rs`), deletes the `.part` file on mismatch, and renames it into place only after the digest matches.
- File and directory names returned by the Hugging Face API are strictly validated (`safe_name` / `listable`) so remote metadata cannot write outside the models folder.
- Direct `.gguf` URLs passed to `lair pull https://...` have no Hugging Face metadata hash to check; prefer pulling by `owner/repo` whenever possible.

### Release Binary Verification (`SHA256SUMS`)

- The release workflow (`.github/workflows/release.yml`) builds every binary directly on GitHub-hosted runners and keeps the GitHub Release in **draft** state until `SHA256SUMS` is generated and uploaded. Because `/releases/latest` skips drafts, installers and `lair update` never see an unverified release.
- `install.sh`, `install.ps1`, and `lair update` (`src/update.rs`) all download `SHA256SUMS`, require an exact entry for the target archive, verify the SHA-256 digest before extracting, and abort without modifying disk if the checksum file is missing or mismatched. `lair update` also executes `lair --version` on the unpacked binary before atomically replacing the current executable.
- Manual verification:

  ```bash
  curl -fsSLO https://github.com/bernardofernandezz/lair/releases/latest/download/SHA256SUMS
  curl -fsSLO https://github.com/bernardofernandezz/lair/releases/latest/download/lair-linux-x86_64-cpu.tar.gz
  sha256sum --ignore-missing -c SHA256SUMS
  ```

### Build Provenance Attestations & Code Signing

- **GitHub build provenance attestations:** Release artifacts and container images (`ghcr.io/bernardofernandezz/lair`) are built directly from tagged commits by `.github/workflows/release.yml`. Where GitHub artifact attestations are published on a release, you can verify provenance against the repository with `gh attestation verify <asset>.tar.gz --repo bernardofernandezz/lair`. You can also audit the workflow and build reproducibly from source using `cargo build --release`.
- **Code signing notes:** Prebuilt macOS and Windows release binaries are currently not signed with an Apple Developer ID or Windows Authenticode certificate. On macOS, Gatekeeper may warn on first launch (or use the Homebrew formula / `xattr -d com.apple.quarantine`); on Windows, SmartScreen may prompt before running `lair.exe`. If your environment requires signed binaries or stricter provenance guarantees, build directly from source from a verified Git tag (`cargo build --release`).
