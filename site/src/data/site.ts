import { readFileSync } from "node:fs";
import { resolve } from "node:path";

/** Content for the landing page. Edit copy, commands and links here; components only render it. */

export const REPO = "https://github.com/bernardofernandezz/lair";
export const RAW = "https://raw.githubusercontent.com/bernardofernandezz/lair/main";
export const doc = (path: string) => `${REPO}/blob/main/${path}`;

// Read from the crate so the version pill never drifts. Build runs from site/.
export const VERSION =
  readFileSync(resolve(process.cwd(), "../Cargo.toml"), "utf8").match(/^version\s*=\s*"([^"]+)"/m)?.[1] ?? "";

export type Install = {
  id: string;
  label: string;
  note: string;
  prompt: "$" | ">";
  lines: string[];
  /** Shown after `lines` in the hero switcher only. */
  then?: string;
  /** Listed in the hero/CTA switcher, not just the Install section. */
  featured?: boolean;
};

export const INSTALLS: Install[] = [
  { id: "unix", label: "Linux & macOS", note: "x86_64, arm64, Apple Silicon", prompt: "$", lines: [`curl -fsSL ${RAW}/install.sh | sh`], then: "lair serve", featured: true },
  { id: "brew", label: "Homebrew", note: "macOS and Linux", prompt: "$", lines: [`brew tap bernardofernandezz/lair ${REPO}`, "brew install bernardofernandezz/lair/lair"], featured: true },
  { id: "win", label: "Windows", note: "10 or 11, PowerShell", prompt: ">", lines: [`irm ${RAW}/install.ps1 | iex`], then: "lair serve", featured: true },
  { id: "docker", label: "Docker", note: "NVIDIA CUDA or CPU", prompt: "$", lines: [`curl -O ${RAW}/compose.yaml`, "docker compose up"], featured: true },
  { id: "nix", label: "Nix", note: "flake, run or develop", prompt: "$", lines: ["nix run github:bernardofernandezz/lair -- serve"] },
];

export const CLIENTS = ["Claude Code", "Continue", "Zed", "Open WebUI", "Aider", "Cline", "OpenAI SDK", "Anthropic SDK", "Ollama clients", "LangChain", "curl"];

export const NAV = [
  { href: "#ollama", label: "From Ollama" },
  { href: "#integrate", label: "Integrations" },
  { href: "#mesh", label: "Mesh" },
  { href: "#agent", label: "Agent" },
  { href: "#trust", label: "Security" },
  { href: doc("docs/benchmarks.md"), label: "Benchmarks" },
];

export const OLLAMA_ENDPOINTS: [string, string][] = [
  ["POST", "/api/chat"], ["POST", "/api/generate"], ["POST", "/api/embed"], ["POST", "/api/embeddings"], ["GET", "/api/tags"],
  ["POST", "/api/show"], ["GET", "/api/ps"], ["POST", "/api/pull"], ["DELETE", "/api/delete"], ["GET", "/api/version"],
];

export type Row = [term: string, value: string, href?: string];

export const OLLAMA_CHANGES: Row[] = [
  ["Your models", "read in place, zero-copy"],
  ["Pull names", "qwen3, llama3.2:3b, gemma3, gpt-oss…"],
  ["Quant choice", "fitted to your VRAM, automatically"],
  ["Speed", "~tok/s estimated before download"],
  ["Proof", "lair bench --compare-ollama"],
  ["Also speaks", "OpenAI /v1 · Anthropic /v1/messages"],
];

export const MESH_NODES = [
  { name: "laptop", backend: "METAL", specs: [["Memory", "16 GB unified"], ["Role", "you are here"], ["Keeps", "chats, files, tools"]], model: "Qwen3-4B", detail: "loaded" },
  { name: "desktop", backend: "VULKAN", specs: [["GPU", "RTX 4090 · 24 GB"], ["Role", "auto picked this"], ["State", "loaded · idle"]], model: "Qwen3-14B", detail: "Q5_K_M", picked: true },
  { name: "mac-studio", backend: "METAL", specs: [["Memory", "64 GB unified"], ["Role", "peer"], ["State", "busy"]], model: "Qwen3-30B-A3B", detail: "MoE" },
];

export const MESH_ROWS: [Row[], Row[]] = [
  [["Discovery", "tailscaled socket, every 60 s"], ["Trust", "tailscale whois, no shared secret"], ["Protocol", "direct, encrypted, no coordinator"]],
  [["Remote pulls", "lair pull <repo> --node box"], ["Manage", "Settings → Models, any node"], ["Off-tailnet", "--peer host:port"]],
];

export const AGENT_ROWS: Row[] = [
  ["Tools", "files, run_command, web_search, fetch_url"],
  ["Approvals", "allow once · this chat · deny"],
  ["Sandbox", "bwrap on Linux · Seatbelt on macOS"],
  ["MCP", "mcp.json, hot-reloaded"],
  ["Steps", "update_plan, up to 20 per reply"],
];

export const MEMORY_ROWS: Row[] = [
  ["Chats", "SQLite, searchable, cite with @"],
  ["Search", "FTS5 + local bge-m3 embeddings"],
  ["Documents", "PDFs, code and Markdown"],
  ["Skills", "a folder with skill.json + prompt.md"],
  ["Where", "~/.local/share/lair, nowhere else"],
];

/** `body` may contain inline <code>. */
export const TRUST = [
  { icon: "eye", title: "No hidden traffic", body: "UI and fonts are embedded in the binary. No CDNs, no analytics, no phone-home." },
  { icon: "lock", title: "Workspace jail", body: "Agent file tools take relative paths inside the workspace and reject <code>..</code> and escaping symlinks." },
  { icon: "hand", title: "Explicit approvals", body: "Anything that writes, runs, reaches the network or calls MCP shows the exact arguments first." },
  { icon: "shield", title: "OS sandbox", body: "Approved commands run in bwrap or sandbox-exec: writes only to the workspace and <code>/tmp</code>, network blocked." },
  { icon: "check", title: "Verified downloads", body: "Hugging Face files are checked against published SHA-256. Installers and <code>lair update</code> require <code>SHA256SUMS</code>." },
  { icon: "seal", title: "Build provenance", body: "Releases ship SLSA attestations. Verify with <code>gh attestation verify</code>." },
];

export const FEATURES = [
  { title: "Fit", blurb: "Tuned for the machine it runs on.", items: ["CPU, RAM and GPU probing", "Live Hugging Face ranking", "MoE-aware speed estimates", "Per-model VRAM & ctx fitting", "Multi-model LRU pool", "KV-cache prefix reuse"] },
  { title: "Speak", blurb: "Every API your tools expect.", items: ["OpenAI /v1", "Ollama /api", "Anthropic /v1/messages", "Tool calling on any model", "JSON schema grammar", "Local embeddings"] },
  { title: "Use", blurb: "Wherever you work.", items: ["Web chat & PWA", "lair app desktop window", "lair tui in the terminal", "Autostart at login", "Menu-bar & tray helpers", "3D scenes skill"] },
];

export const FOOTER = [
  { title: "Product", links: [["From Ollama", "#ollama"], ["Mesh", "#mesh"], ["Agent", "#agent"], ["Install", "#install"]] },
  { title: "Docs", links: [["Claude Code", doc("docs/claude-code.md")], ["Integrations", doc("docs/integrations.md")], ["Desktop & tray", doc("docs/desktop.md")], ["Benchmarks", doc("docs/benchmarks.md")]] },
  { title: "Trust", links: [["Threat model", doc("docs/security.md")], ["Report a vulnerability", doc("SECURITY.md")], ["Releases", `${REPO}/releases`]] },
  { title: "Community", links: [["GitHub", REPO], ["Discussions", `${REPO}/discussions`], ["Roadmap", doc("ROADMAP.md")], ["Contributing", doc("CONTRIBUTING.md")]] },
];
