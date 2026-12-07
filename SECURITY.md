# Security

lair runs models, shell commands and file edits on your machine, so security bugs matter here.

For the full threat model, zero-telemetry network audit, OS command sandboxing details (`--sandbox` / `sandbox` setting), and supply-chain verification, see [`docs/security.md`](docs/security.md).

## Zero telemetry & local-first design

lair includes no analytics, crash reporters, or background phone-home checks. Prompts, replies, conversations, embeddings, and files stay on hardware you own. Every outbound network request lair can make is explicitly user-triggered or user-configured and documented in [`docs/security.md`](docs/security.md#1-zero-telemetry-guarantee).

## OS command sandboxing

Agent `run_command` calls require explicit user approval and use OS-level sandboxing by default (`auto` mode; configurable via `--sandbox` or Settings as `auto`, `strict`, or `off`):

- **Linux**: `bwrap` (bubblewrap) with a read-only root filesystem, writable workspace bind, ephemeral `/tmp`, and isolated network namespace (`--unshare-net`).
- **macOS**: `/usr/bin/sandbox-exec` (Seatbelt) denying file writes outside the workspace and `/tmp`, and denying outbound network access.
- **Windows / hosts without `bwrap`**: `auto` falls back to the plain shell; use `strict` to refuse unsandboxed execution, or run lair in Docker.

## Reporting a vulnerability

Report it privately through [GitHub's vulnerability reporting](https://github.com/bernardofernandezz/lair/security/advisories/new), not in a public issue. Say what an attacker can do, and how to reproduce it. You'll get an answer within a week.

## What counts

- Reaching the API or UI without the token when `LAIR_TOKEN` is set, or from outside the tailnet when trust is limited to it.
- An agent tool running without approval, a path escaping the workspace jail, or a command bypassing an active OS sandbox (`bubblewrap` or `seatbelt`).
- A download that isn't checked against its hash, or a model, skill or URL that makes lair fetch or run something it shouldn't.
- Anything that sends telemetry, prompts, replies or files off the machine without being asked.

Not a vulnerability: commands you approved acting within the workspace or when sandboxing is turned off or unavailable (for example on Windows, or on Linux without `bwrap`), or a skill you installed steering the model.

Only the latest release gets fixes.
