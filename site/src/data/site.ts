import { readFileSync } from "node:fs";
import { resolve } from "node:path";

/** Data for the landing page: commands, links, names. Words people read live in ../i18n, one file per language. */

export const REPO = "https://github.com/bernardofernandezz/lair";
export const RAW = "https://raw.githubusercontent.com/bernardofernandezz/lair/main";
export const doc = (path: string) => `${REPO}/blob/main/${path}`;

// Read from the crate so the version pill never drifts. Build runs from site/.
export const VERSION =
  readFileSync(resolve(process.cwd(), "../Cargo.toml"), "utf8").match(/^version\s*=\s*"([^"]+)"/m)?.[1] ?? "";

export type Install = {
  id: "unix" | "brew" | "win" | "docker" | "nix";
  label: string;
  prompt: "$" | ">";
  lines: string[];
  /** Shown after `lines` in the hero switcher only. */
  then?: string;
  /** Listed in the hero/CTA switcher, not just the Install section. */
  featured?: boolean;
};

export const INSTALLS: Install[] = [
  { id: "unix", label: "Linux & macOS", prompt: "$", lines: [`curl -fsSL ${RAW}/install.sh | sh`], then: "lair serve", featured: true },
  { id: "brew", label: "Homebrew", prompt: "$", lines: [`brew tap bernardofernandezz/lair ${REPO}`, "brew install bernardofernandezz/lair/lair"], featured: true },
  { id: "win", label: "Windows", prompt: ">", lines: [`irm ${RAW}/install.ps1 | iex`], then: "lair serve", featured: true },
  { id: "docker", label: "Docker", prompt: "$", lines: [`curl -O ${RAW}/compose.yaml`, "docker compose up"], featured: true },
  { id: "nix", label: "Nix", prompt: "$", lines: ["nix run github:bernardofernandezz/lair -- serve"] },
];

export const CLIENTS = ["Claude Code", "Continue", "Zed", "Open WebUI", "Aider", "Cline", "OpenAI SDK", "Anthropic SDK", "Ollama clients", "LangChain", "curl"];

/** `key` names the label in the dictionaries' `nav`. */
export const NAV = [
  { href: "#ollama", key: "ollama" },
  { href: "#integrate", key: "integrate" },
  { href: "#mesh", key: "mesh" },
  { href: "#agent", key: "agent" },
  { href: "#trust", key: "trust" },
  { href: doc("docs/benchmarks.md"), key: "benchmarks" },
] as const;

export const OLLAMA_ENDPOINTS: [string, string][] = [
  ["POST", "/api/chat"], ["POST", "/api/generate"], ["POST", "/api/embed"], ["POST", "/api/embeddings"], ["GET", "/api/tags"],
  ["POST", "/api/show"], ["GET", "/api/ps"], ["POST", "/api/pull"], ["DELETE", "/api/delete"], ["GET", "/api/version"],
];

/** [term, value, href?] */
export type Row = string[];

/** Specs and the loaded model's detail come from the dictionaries' `mesh.nodes`, in this order. */
export const MESH_NODES = [
  { name: "laptop", backend: "METAL", model: "Qwen3-4B" },
  { name: "desktop", backend: "VULKAN", model: "Qwen3-14B", picked: true },
  { name: "mac-studio", backend: "METAL", model: "Qwen3-30B-A3B" },
];

/** Icons for the dictionaries' `trust.items`, in order. */
export const TRUST_ICONS = ["eye", "lock", "hand", "shield", "check", "seal"] as const;

/** Link targets for the dictionaries' `footer.cols`, in order. */
export const FOOTER = {
  product: ["#ollama", "#mesh", "#agent", "#install"],
  docs: [doc("docs/claude-code.md"), doc("docs/integrations.md"), doc("docs/desktop.md"), doc("docs/benchmarks.md")],
  trust: [doc("docs/security.md"), doc("SECURITY.md"), `${REPO}/releases`],
  community: [REPO, `${REPO}/discussions`, doc("ROADMAP.md"), doc("CONTRIBUTING.md")],
} as const;
