/** English copy: the source of truth. Every other locale must have exactly these keys, the same array lengths and
 *  the same `{placeholders}` and HTML tags (checked on every build in ./index.ts). Commands, code, URLs and product
 *  or API names stay as they are in every language. */
const en = {
  meta: {
    title: "lair — local AI on hardware you own",
    description:
      "lair reads your hardware, picks the best model, and turns all your machines into one AI. Single Rust binary on llama.cpp with OpenAI, Ollama and Anthropic APIs. Zero telemetry.",
  },
  header: {
    home: "lair home",
    primary: "Primary",
    version: "What changed in version {version}",
    theme: "Toggle color theme",
    language: "Language",
    install: "Install",
  },
  nav: { ollama: "From Ollama", integrate: "Integrations", mesh: "Mesh", agent: "Agent", trust: "Security", benchmarks: "Benchmarks" },
  /** Shown to visitors whose browser prefers this language while they read another one. */
  hint: { switchTo: "Read this page in English", dismiss: "Dismiss" },
  hero: {
    tabs: "What lair is for",
    modes: {
      local: {
        label: "Local AI",
        top: "Your hardware picks the model.",
        dim: "Your machines become one AI.",
        lede: "lair reads your CPU, RAM and every GPU, downloads the best model that fits, and serves it with <strong>OpenAI, Ollama and Anthropic APIs</strong> on one port. Built on llama.cpp. Nothing leaves hardware you own.",
      },
      ollama: {
        label: "Ollama drop-in",
        top: "Switch from Ollama",
        dim: "without re-downloading a thing.",
        lede: "lair reads <code>~/.ollama/models</code> in place and answers the same <strong>/api</strong> calls on port 11434. Your clients don't notice the swap. Your models get fitted to your VRAM.",
      },
      mesh: {
        label: "Mesh",
        top: "Every machine you own,",
        dim: "one AI across your tailnet.",
        lede: "Nodes on Tailscale find each other, trust requests through <code>tailscale whois</code>, and route each message to the <strong>biggest fast model</strong> that's free right now.",
      },
    },
    install: "Install lair",
    github: "View on GitHub",
    verified: "SHA-256 verified · SLSA provenance",
    telemetry: "Zero telemetry · MIT",
  },
  demo: {
    label: "What lair does",
    run: "Run",
    build: "Build",
    hw: "Hardware pick",
    ol: "Ollama drop-in",
    mesh: "Mesh",
    cc: "Claude Code",
    ag: "Agent",
    note: "Example sessions. Models and speeds depend on your hardware.",
  },
  clients: { label: "Works with", kicker: "Works with the tools you already use" },
  statement: {
    kicker: "Why lair exists",
    text: "Your prompts, your files and your models belong on hardware you own. So lair sends nothing you didn't ask for, runs the best model each machine can hold, and lets every computer you own share the work.",
    caption: "MIT licensed · zero telemetry",
  },
  overview: {
    runtime: {
      title: "Runtime",
      body: "Fits the best model to the machine it's on, then serves it on every API your tools expect.",
      links: [["From Ollama", "zero re-downloads"], ["Integrations", "OpenAI · Anthropic · Ollama"], ["Mesh", "all machines, one AI"]],
    },
    workspace: {
      title: "Workspace",
      body: "Chat, an agent that asks before it acts, and memory across every conversation. On device.",
      links: [["Agent & memory", "tools, MCP, search"], ["Security", "sandbox · approvals"], ["Install", "one line, no root"]],
    },
  },
  ollama: {
    eyebrow: "Move",
    title: "Switch from Ollama in 30 seconds",
    lede: "Zero re-downloads. lair reads <code>~/.ollama/models</code> in place, vision projectors included, and never modifies or deletes Ollama's blobs.",
    steps: [
      ["Stop Ollama", "Its models stay exactly where they are."],
      ["lair serve --port 11434", "Same port, same /api calls."],
      ["Keep working", "Your clients don't notice the swap."],
    ],
    same: { title: "Same port, same calls", sub: "Stop Ollama, start lair on 11434. Your clients don't notice." },
    endpoints: "Ollama endpoints",
    changes: {
      title: "What changes",
      sub: "Everything you had, plus what Ollama leaves to you.",
      rows: [
        ["Your models", "read in place, zero-copy"],
        ["Pull names", "qwen3, llama3.2:3b, gemma3, gpt-oss…"],
        ["Quant choice", "fitted to your VRAM, automatically"],
        ["Speed", "~tok/s estimated before download"],
        ["Proof", "lair bench --compare-ollama"],
        ["Also speaks", "OpenAI /v1 · Anthropic /v1/messages"],
      ],
    },
  },
  integrate: {
    eyebrow: "Integrate",
    title: "Point the tools you already use at one port",
    lede: "OpenAI, Ollama and Anthropic APIs on <code>:8080</code> with CORS, tool calling on any chat model, grammar-constrained JSON and local embeddings.",
    claude: { title: "Claude Code, locally", sub: "Native Messages API with streaming, tools, thinking and images." },
    sdk: { title: "Any OpenAI SDK", sub: "Change the base URL. Keep your code." },
    endpoints: "Endpoints",
    prefixCache: "Prefix cache",
    configs: "Configs",
  },
  mesh: {
    eyebrow: "Mesh",
    title: "All your machines, one AI",
    lede: "Nodes on your Tailscale network find each other and trust requests through <code>tailscale whois</code>. Pick <code>model@machine</code>, or let <code>auto</code> route each message.",
    board: "Example tailnet with three lair nodes",
    why: "biggest fast model across your machines, weighing what's loaded and how busy each node is. Images go to a local vision model.",
    picked: "auto picked this",
    nodes: [
      { specs: [["Memory", "16 GB unified"], ["Role", "you are here"], ["Keeps", "chats, files, tools"]], detail: "loaded" },
      { specs: [["GPU", "RTX 4090 · 24 GB"], ["Role", "auto picked this"], ["State", "loaded · idle"]], detail: "Q5_K_M" },
      { specs: [["Memory", "64 GB unified"], ["Role", "peer"], ["State", "busy"]], detail: "MoE" },
    ],
    rows: [
      [["Discovery", "tailscaled socket, every 60 s"], ["Trust", "tailscale whois, no shared secret"], ["Protocol", "direct, encrypted, no coordinator"]],
      [["Remote pulls", "lair pull <repo> --node box"], ["Manage", "Settings → Models, any node"], ["Off-tailnet", "--peer host:port"]],
    ],
  },
  agent: {
    eyebrow: "Work",
    title: "An agent that asks before it acts",
    lede: "Agent mode gets workspace tools, a plan, up to 100 steps and your MCP servers. Memory searches every chat and workspace document, all on device.",
    agent: {
      title: "Agent",
      sub: "Reads freely. Writes, runs and fetches only with your approval.",
      rows: [
        ["Tools", "files, run_command, web_search, fetch_url"],
        ["Approvals", "allow once · this chat · deny"],
        ["Sandbox", "bwrap on Linux · Seatbelt on macOS"],
        ["MCP", "mcp.json, hot-reloaded"],
        ["Steps", "update_plan, up to 100 per reply"],
      ],
    },
    memory: {
      title: "Memory",
      sub: "Hybrid search over what you've said and what you've saved.",
      rows: [
        ["Chats", "SQLite, searchable, cite with @"],
        ["Search", "FTS5 + local bge-m3 embeddings"],
        ["Documents", "PDFs, code and Markdown"],
        ["Skills", "standard SKILL.md folders"],
        ["Where", "~/.local/share/lair, nowhere else"],
      ],
    },
  },
  trust: {
    eyebrow: "Trust",
    title: "Zero telemetry. Prompts never leave hardware you own.",
    lede: "Every optional outbound request is listed in the <a>network audit</a>, including air-gapped startup.",
    builtIn: "built in",
    items: [
      ["No hidden traffic", "UI and fonts are embedded in the binary. No CDNs, no analytics, no phone-home."],
      ["Workspace jail", "Agent file tools take relative paths inside the workspace and reject <code>..</code> and escaping symlinks."],
      ["Explicit approvals", "Anything that writes, runs, reaches the network or calls MCP shows the exact arguments first."],
      ["OS sandbox", "Approved commands run in bwrap or sandbox-exec: writes only to the workspace, <code>/tmp</code> and package caches. <code>strict</code> mode also blocks the network."],
      ["Verified downloads", "Hugging Face files are checked against published SHA-256. Installers and <code>lair update</code> require <code>SHA256SUMS</code>."],
      ["Build provenance", "Releases ship SLSA attestations. Verify with <code>gh attestation verify</code>."],
    ],
  },
  install: {
    eyebrow: "Install",
    title: "One line, or your package manager",
    lede: "Installs into your user folder without root. Picks Vulkan when a GPU driver is present, Metal on Apple Silicon, CPU otherwise.",
    notes: { unix: "x86_64, arm64, Apple Silicon", brew: "macOS and Linux", win: "10 or 11, PowerShell", docker: "NVIDIA CUDA or CPU", nix: "flake, run or develop" },
    method: "Install method",
    copy: "Copy {method} install command",
    manifests: "manifests on every release",
    releases: "Open releases",
  },
  features: {
    eyebrow: "Everything else",
    title: "One binary.<br />No accounts, no seats, no cloud.",
    lede: "Everything here ships in the MIT-licensed release. Run <code>lair serve</code> and open <code>localhost:8080</code>.",
    // shortcut: one plural form; every column has 5+ items, which is the same form in all current languages.
    count: "{n} features",
    cols: [
      { title: "Fit", blurb: "Tuned for the machine it runs on.", items: ["CPU, RAM and GPU probing", "Live Hugging Face ranking", "MoE-aware speed estimates", "Per-model VRAM & ctx fitting", "Multi-model LRU pool", "KV-cache prefix reuse"] },
      { title: "Speak", blurb: "Every API your tools expect.", items: ["OpenAI /v1", "Ollama /api", "Anthropic /v1/messages", "Tool calling on any model", "JSON schema grammar", "Local embeddings"] },
      { title: "Use", blurb: "Wherever you work.", items: ["Web chat", "lair app desktop window", "lair chat in the terminal", "Autostart at login", "3D scenes skill"] },
    ],
  },
  cta: { top: "Your hardware. Your models.", dim: "One AI across every machine.", star: "Star on GitHub" },
  footer: {
    about: "Reads your hardware, picks the best model, and turns all your machines into one AI.",
    cols: {
      product: { title: "Product", links: ["From Ollama", "Mesh", "Agent", "Install"] },
      docs: { title: "Docs", links: ["Claude Code", "Integrations", "Desktop", "Benchmarks"] },
      trust: { title: "Trust", links: ["Threat model", "Report a vulnerability", "Releases"] },
      community: { title: "Community", links: ["GitHub", "Discussions", "Roadmap", "Contributing"] },
    },
    license: "MIT licensed · built on llama.cpp",
    trackers: "This site loads no trackers either.",
  },
};

export type Dict = typeof en;
export default en;
