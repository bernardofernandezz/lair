import { fmt, messages } from "./i18n";

const T = messages("api");
/**
 * `node` is the peer machine the model runs on; absent for this one.
 * `size` is the file's bytes and `ctx` the context it runs with. `quant`, `family` and `params` come from
 * the GGUF itself; `tps` is tokens per second here (`measured` on this very model, else estimated from
 * others). All absent or zero from older peers.
 */
export type ModelInfo = {
  id: string; node?: string | null; thinks: boolean; loaded: boolean; vision?: boolean; size?: number; ctx?: number;
  quant?: string; family?: string; params?: number; embedding?: boolean; tps?: number; measured?: boolean;
  /** Runs at a cloud provider the user added (`model@provider`, `node` is the provider). */
  cloud?: boolean;
  /** A speech model for voice mode: `stt` hears, `tts` speaks. */
  speech?: "stt" | "tts";
};

/** The model id that lets lair choose per request. */
export const AUTO = "auto";

/**
 * The models a chat can pick: embedding and speech models are left out, and `auto` comes first, standing for
 * whatever lair would choose (so it thinks or sees if any model does).
 */
export function chatModels(all: ModelInfo[]): ModelInfo[] {
  const chat = all.filter((m) => !m.embedding && !m.speech);
  const auto: ModelInfo = { id: AUTO, thinks: chat.some((m) => m.thinks), loaded: false, vision: chat.some((m) => m.vision && !m.node) };
  return [auto, ...chat];
}

/** A model in memory on this machine. */
export type LoadedModel = { id: string; ctx: number; gpu_layers: number; layers: number; size: number; busy: boolean; expires_in?: number };

/** A model's own name: a peer's models are listed as `name@node`. */
export const modelName = (m: ModelInfo) => (m.node ? m.id.slice(0, -(m.node.length + 1)) : m.id);

/** Where the app shows a conversation. */
export const convPath = (id: string) => `/c/${id}`;
/** `reasoning_effort` values the server understands. */
export type Effort = "none" | "low" | "medium" | "high";
export type SkillInfo = { id: string; name: string };
export type Ref = { id: string; title: string };

export type Conversation = {
  id: string;
  title: string;
  model: string | null;
  effort: Effort | null;
  agent: boolean;
  /** The project folder Code mode opened for it; null: lair's workspace. */
  workspace: string | null;
  created: number;
  updated: number;
};

export type ToolStatus = "ok" | "error" | "denied";

/** One agent step as the server reports it; `label` is what to call it on screen. */
export type ToolCall = { id: string; name: string; label?: string; subject?: string; arguments: Record<string, unknown>; needs_approval: boolean };
export type ToolResult = { id: string; status: ToolStatus; output: string };

/** A file attached to a user message, as it is stored with it. */
export type AttachmentInfo = { id: string; name: string; chars: number; image?: boolean };
/** The file extensions the server accepts, by what it does with them. */
export type FileTypes = { documents: string[]; images: string[] };
/** An upload the server accepted: the workspace id goes back in the turn, the name is for display. */
export type UploadedFile = { id: string; name: string };

export type StoredMessage = {
  id: number;
  /** `summary`: older turns compacted to fit the context; the messages it stands in for are still listed. */
  role: "user" | "assistant" | "tool" | "summary";
  content: string;
  reasoning: string | null;
  skill: SkillInfo | null;
  /** An agent step; its output is the message's `content`. */
  tool: (Omit<ToolCall, "needs_approval"> & { status: ToolStatus; raw: string }) | null;
  refs: Ref[];
  attachments: AttachmentInfo[];
  /** The final reply of an agent turn that acted: what it changed and ran. */
  receipt?: Receipt | null;
  created: number;
};

/** What an agent turn changed and ran, and how it ended, as `src/agent/receipt.rs` builds it. */
export type Receipt = {
  verdict: "verified" | "failing" | "unverified";
  why: string;
  files: { path: string; added: number; removed: number; created: boolean; deleted: boolean }[];
  checks: { command: string; passed: boolean; exit_code: number | null; tail: string; after: string | null; by_lair: boolean }[];
  lsp: { path: string; errors: number }[];
  servers: { command: string; port: number | null; contacted: boolean; answered: boolean }[];
  unrun: string[];
  models: { id: string; cloud: boolean }[];
  cost_usd: number | null;
  claims: { said: string; but: string }[];
};

export type Hit = { id: string; title: string; snippet: string };

export type SlashCommand = { name: string; description: string; argumentHint: string };

export type Skill = {
  id: string;
  name: string;
  description: string;
  when: string[];
  prompt: string;
  origin: "builtin" | "extra" | "created" | "installed";
  source: string | null;
  enabled: boolean;
};

export type SkillDraft = Pick<Skill, "name" | "description" | "when" | "prompt">;
export type IndexEntry = { id: string; name: string; description: string; url: string };

/** How a model file compares with this machine: all on the GPU (or RAM), partly on the CPU, or not at all. */
export type Fit = "fits" | "tight" | "no";
export type Gpu = { name: string; total: number; free: number };
export type Hardware = {
  cpu: string; cores: number; ram: number; ram_free: number; gpus: Gpu[]; vram: number; vram_free: number;
  backend: "cuda" | "vulkan" | "metal" | "cpu"; wsl: boolean;
};
/** `parts` is how many files it downloads as; `tps` the tokens per second it should reach here, once something ran to estimate from. */
export type HubFile = { name: string; size: number; mmproj: boolean; fit: Fit; installed: boolean; parts?: number; tps?: number };
export type HubRepo = { id: string; downloads: number; likes: number };
/** Why a suggestion is listed where it is. */
export type Why = "fits" | "tight" | "fast" | "slow" | "trusted" | "trending" | "gated" | "low_quant";
/** A repo with the file recommended for this machine; `best` is the one to get. `about` is set for the repos lair curates. */
export type Suggestion = {
  repo: string; about: string; pick: HubFile | null; vision: boolean; thinks: boolean; params: number;
  downloads: number; likes: number; why: Why[]; best: boolean;
};
/** `verifying`: every byte is here and being checked against the published hash. A failed one resumes when started again. */
export type Download = { repo: string; file: string; done: number; total: number; finished: boolean; verifying?: boolean; error?: string };
/** Something memory found: a piece of a chat or of a workspace file. */
export type MemoryHit = { source: "chat" | "file"; ref: string; title: string; text: string; similarity?: number };
/** What memory holds; `model` is the embedding model in use, `suggested` the one to download when there is none. */
export type MemoryStatus = { enabled: boolean; pieces: number; embedded: number; model: string | null; suggested: { repo: string; file: string } };

/** One undoable file edit by the agent: `call` is the tool call's id, `created` means undo removes the file,
 *  `ago` is seconds since it and `lines` the lines it added (negative: removed). */
export type Edit = { call: string; tool: string; path: string; created: boolean; ago: number; lines: number };
/** What left this machine since lair started, per destination; `badge` reads like `⛨ local` or `↑ hub 1.2 GB`,
 *  `left` is set once something went beyond the user's own machines. */
export type Egress = {
  badge: string;
  left: boolean;
  tally: { name: string; requests: number; bytes: number }[];
  /** Airplane mode: every request off this machine is refused. */
  offline?: boolean;
  /** Cloud providers reached, with what was sent to them. */
  hosts?: { host: string; requests: number; sent: number; received: number }[];
};
/** This session's tokens: cloud ones at their prices, local ones at what they would have cost on `reference`. */
export type Cost = { cloud_usd: number; cloud_tokens: number; local_tokens: number; local_usd: number; reference: string };
/** The HUD: this node, its memory use (`VRAM 5.0/8.0 GB`), the models in its memory and the peers online. */
export type Status = {
  node: string;
  memory: string | null;
  loaded: LoadedModel[];
  peers: number;
  verify: string | null;
  egress: Egress;
  sandbox?: SandboxMode;
  /** Slots other parts of lair fill: share of the context window used (0–100), and spend so far. Shown when present. */
  context?: number;
  cost?: Cost;
};
/** `GET /lair/v1/workspace`: the agent's folder; `branch` is null outside a git checkout, and the counts are
 *  the lines added and removed over `files` changed files since the last commit. */
export type WorkspaceInfo = { path: string; branch: string | null; added: number; removed: number; files: number; project?: Project };
/** What the empty Code screen knows about the folder: three tasks to offer (`key` picks the wording, `arg` fills it). */
export type Project = { readme: boolean; test: string | null; todos: number; dirty: number; suggestions: { key: string; arg: string }[] };
/** A file before and after a change; null: absent. `binary` files carry no text. */
export type Change = { path: string; before: string | null; after: string | null; binary: boolean; call?: string; tool?: string };
/** One tool the agent ran, from `<data>/audit.jsonl`; `at` is Unix seconds. */
export type AuditEntry = { at: number; conv: string; tool: string; subject: string; arguments: unknown; status: ToolStatus; sandbox?: string };

/** `GET /lair/v1/pair`: LAN discovery (`--lan`) and the nodes paired with this one; never their secrets. */
export type Pairing = {
  lan: boolean;
  name: string;
  seen: { name: string; addr: string; paired: boolean }[];
  paired: { name: string; addr: string }[];
};

/** Who a node on the tailnet says it is. */
export type NodeInfo = { name: string; version: string; models: ModelInfo[]; active?: number };

/** OS-level sandbox for the agent's `run_command` tool. */
export type SandboxMode = "auto" | "strict" | "off";
/** What `/lair/v1/settings` reports about command sandboxing on this machine. */
export type SandboxStatus = { mode: SandboxMode; active: boolean; backend: string | null; detail: string };

/** Runtime settings. The command line and the UI write the same shape; a flag wins over what was saved. */
export type Config = Partial<{
  searxng: string;
  skillsIndex: string;
  name: string;
  peers: string[];
  reasoning: Effort;
  trustTailnet: boolean;
  /** Write-only: the server answers `true` in its place once one is saved. */
  hfToken: string | boolean;
  memory: boolean;
  sandbox: SandboxMode;
  /** Shell command run after the agent changes files; a failure goes back to the model. */
  verify: string;
  /** Cloud providers; each `key` is write-only like `hfToken`. */
  providers: Provider[];
  router: "off" | "hybrid";
  /** The model hybrid routing sends hard steps to. */
  frontier: string;
  /** Airplane mode. */
  offline: boolean;
  /** Runs agent tasks the user's other machines send; only this machine can turn it on. */
  acceptRemoteTasks: boolean;
}>;
export type ProviderKind = "anthropic" | "openai" | "gemini";
export type Provider = { name?: string; kind: ProviderKind; base?: string; key?: string | boolean; models?: string[] };
export type Settings = {
  saved: Config;
  flags: Config;
  tailscale: { socket: boolean; status: TailStatus | null };
  discovered: NodeInfo[];
  system: {
    version: string;
    token: boolean;
    addr: string;
    name: string;
    autoName: string;
    reasoning: Effort;
    trustTailnet: boolean;
    workspace: string;
    models: ModelInfo[];
    /** Models of the cloud providers added, as `model@provider`. */
    cloud: ModelInfo[];
    sandbox: SandboxStatus;
    acceptRemoteTasks: boolean;
  };
};
export type TaskStatus = "running" | "done" | "failed" | "applied" | "interrupted";
/** A background task: an agent run in its own worktree, here or on another machine. */
export type Task = {
  id: string;
  prompt: string;
  status: TaskStatus;
  top: string;
  machine: string | null;
  created: number;
  added: number;
  removed: number;
  answer: string;
  error: string | null;
};
/** What a compaction did: messages summarized, and the estimated tokens of the history after it. */
export type Compacted = { covered: number; tokens: number };
/** This machine as tailscaled reports it; `null` when tailscaled did not answer. */
export type TailStatus = { running: boolean; state: string; host: string; dns: string; ips: string[]; url: string | null };

/** One event of a turn's stream, as the server's `turn::Out` names it. `error` and `stopped` arrive as thrown errors. */
export type TurnEvent =
  | { event: "skill"; data: SkillInfo }
  | { event: "thinking"; data: { text: string } }
  | { event: "answer"; data: { text: string } }
  | { event: "tool_call"; data: ToolCall }
  | { event: "tool_result"; data: ToolResult }
  | { event: "model"; data: { id: string; why: string } }
  | { event: "routed"; data: { id: string; why: string } }
  | { event: "recalled"; data: { notes: MemoryHit[] } }
  | { event: "compacted"; data: Compacted }
  | { event: "receipt"; data: Receipt }
  | { event: "done"; data: { message: number; finish_reason: "stop" | "length"; tokens?: number; model?: string; tps?: number } };

/** What voice mode can use here (`/lair/v1/voice`): the speech models installed, and what to download. */
export type VoiceStatus = {
  stt: string | null;
  tts: string | null;
  /** Without a GPU the speech model talks slower than real time; the system's local voices speak instead. */
  gpu: boolean;
  suggested: { stt: { repo: string; file: string }; tts: { repo: string; file: string } };
};

export class AuthError extends Error {}

/** The connection to the server ended mid-turn (it stopped, restarted or became unreachable); what it generated is saved. */
export class ConnectionLost extends Error {}

async function check(r: Response): Promise<Response> {
  if (r.status === 401) throw new AuthError(T.badToken);
  if (!r.ok) {
    const body = await r.json().catch(() => null);
    throw new Error(body?.error?.message ?? fmt(T.answered, { status: String(r.status) }));
  }
  return r;
}

type Frame = { event: string; data: string };

/** Wraps one file in the field name every upload endpoint reads. */
function one(field: string, file: File): FormData {
  const form = new FormData();
  form.append(field, file);
  return form;
}

/** Splits complete SSE frames off the front of `buf`; returns them and the unfinished rest. */
export function takeFrames(buf: string): [Frame[], string] {
  const parts = buf.split("\n\n");
  const rest = parts.pop()!;
  const frames = parts.map((raw) => {
    let event = "message";
    const data: string[] = [];
    for (const line of raw.split("\n")) {
      if (line.startsWith("event:")) event = line.slice(6).trim();
      else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
    }
    return { event, data: data.join("\n") };
  });
  return [frames.filter((f) => f.data), rest];
}

export type Api = ReturnType<typeof client>;

/** Every server call, authenticated with `token` (empty when the server has none). */
export function client(token: string) {
  const headers: Record<string, string> = token ? { Authorization: `Bearer ${token}` } : {};
  const json = { ...headers, "content-type": "application/json" };
  const get = async <T>(path: string): Promise<T> => (await check(await fetch(path, { headers }))).json();
  const send = async <T>(method: string, path: string, body?: unknown): Promise<T> => {
    const r = await check(await fetch(path, { method, headers: json, body: body === undefined ? undefined : JSON.stringify(body) }));
    return r.status === 204 ? (undefined as T) : r.json();
  };
  const conv = (id: string) => `/lair/v1/conversations/${encodeURIComponent(id)}`;
  /** Multipart calls set their own content-type; only the token rides along. */
  const upload = async <T>(path: string, form: FormData): Promise<T> => (await check(await fetch(path, { method: "POST", headers, body: form }))).json();

  /** The calls that manage one node's models: a peer's when `node` names one, else this machine's. */
  const onNode = (node: string) => {
    const at = (path: string) => (node ? `${path}${path.includes("?") ? "&" : "?"}node=${encodeURIComponent(node)}` : path);
    return {
      /** The node's models, embedding ones included, and which are in memory. */
      localModels: () => get<{ models: ModelInfo[]; loaded: LoadedModel[] }>(at(`/lair/v1/models`)),
      /** Deletes a model's files; answers the bytes freed. */
      removeModel: (id: string) => send<{ freed: number }>("DELETE", at(`/lair/v1/models/${encodeURIComponent(id)}`)),
      unloadModel: (id: string) => send<void>("POST", at(`/lair/v1/models/${encodeURIComponent(id)}/unload`)),
      hardware: () => get<Hardware>(at(`/lair/v1/hub/hardware`)),
      suggested: () => get<Suggestion[]>(at(`/lair/v1/hub/suggested`)),
      searchHub: (q: string) => get<HubRepo[]>(at(`/lair/v1/hub/search?q=${encodeURIComponent(q)}`)),
      hubFiles: (repo: string) => get<{ files: HubFile[]; pick: string | null }>(at(`/lair/v1/hub/files?repo=${encodeURIComponent(repo)}`)),
      downloads: () => get<Download[]>(at(`/lair/v1/hub/downloads`)),
      download: (repo: string, file: string) => send<void>("POST", at(`/lair/v1/hub/downloads`), { repo, file }),
      /** Cancels a running download (deleting what it fetched), or dismisses a finished or failed one. */
      cancelDownload: (repo: string, file: string) =>
        send<void>("DELETE", at(`/lair/v1/hub/downloads?repo=${encodeURIComponent(repo)}&file=${encodeURIComponent(file)}`)),
    };
  };

  return {
    ...onNode(""),
    /** The same calls, answered by the tailnet node called `node`. */
    at: onNode,
    /** Throws AuthError when the token is missing or wrong. */
    models: async (): Promise<ModelInfo[]> => chatModels((await get<{ data: ModelInfo[] }>("/v1/models")).data),
    memory: () => get<MemoryStatus>("/lair/v1/memory"),
    /** Forgets everything; chats and files are indexed again from scratch. */
    clearMemory: () => send<void>("DELETE", "/lair/v1/memory"),
    /**
     * Trades the token for the HttpOnly `lair_asset` cookie.
     * GLTF textures are loaded by `<img>`, which cannot send an Authorization header.
     */
    session: () => send<void>("POST", "/v1/session"),
    conversations: () => get<Conversation[]>("/lair/v1/conversations"),
    search: (q: string) => get<Hit[]>(`/lair/v1/conversations/search?q=${encodeURIComponent(q)}`),
    create: (c: Partial<Pick<Conversation, "model" | "effort" | "agent" | "workspace">>) => send<Conversation>("POST", "/lair/v1/conversations", c),
    read: (id: string) => get<{ conversation: Conversation; messages: StoredMessage[] }>(conv(id)),
    update: (id: string, c: Partial<Pick<Conversation, "title" | "model" | "effort" | "agent">>) =>
      send<Conversation>("PATCH", conv(id), c),
    remove: (id: string) => send<void>("DELETE", conv(id)),
    /** The agent's undoable file edits in this conversation, oldest first. */
    checkpoints: (id: string) => get<Edit[]>(`${conv(id)}/checkpoints`),
    /** Reverts the last `n` file edits, newest first; `error` says why it stopped early. */
    undo: (id: string, n: number) => send<{ undone: Edit[]; error: string | null }>("POST", `${conv(id)}/undo`, { n }),
    /** Summarizes older turns into one stored summary; `compacted` is null when there is nothing older than the latest turn. */
    compact: (id: string, focus?: string) => send<{ compacted: Compacted | null }>("POST", `${conv(id)}/compact`, { focus }),
    /** The biggest chat model past `model`, here or on a peer; throws when there is none. */
    escalate: (model: string) => get<{ model: string }>(`/lair/v1/escalate?model=${encodeURIComponent(model)}`),
    status: () => get<Status>("/lair/v1/status"),
    /** A conversation's folder, a folder picked for a new one (`path`), or lair's workspace. */
    workspace: (q: { conv?: string | null; path?: string | null } = {}) =>
      get<WorkspaceInfo>(
        q.conv ? `/lair/v1/workspace?conv=${encodeURIComponent(q.conv)}` : q.path ? `/lair/v1/workspace?path=${encodeURIComponent(q.path)}` : "/lair/v1/workspace",
      ),
    /** The system's folder dialog; `path` is null when cancelled. Throws when this system has none. */
    pickFolder: () => send<{ path: string | null }>("POST", "/lair/v1/folder/pick"),
    /** One tool call's change; throws once lair restarted and no longer has it. */
    change: (id: string, call: string) => get<Change>(`${conv(id)}/changes/${encodeURIComponent(call)}`),
    /** Every file this conversation changed, before its first change and now. */
    changes: (id: string) => get<Change[]>(`${conv(id)}/changes`),
    /** Takes back one hunk of a call's change: its lines with context, before and after, joined by `\n`. */
    reject: (id: string, r: { call: string; before: string; after: string; line: number }) => send<void>("POST", `${conv(id)}/reject`, r),
    /** Puts a file back as it was before this conversation changed it. */
    revert: (id: string, path: string) => send<void>("POST", `${conv(id)}/revert`, { path }),
    /** The newest `n` tool calls the agent made, newest first; `path` is null when the log is off. */
    audit: (n = 50) => get<{ path: string | null; entries: AuditEntry[] }>(`/lair/v1/audit?n=${n}`),
    tasks: () => get<Task[]>("/lair/v1/tasks"),
    /** A task, the last lines of its log and its changes as a unified diff. */
    task: (id: string) => get<{ task: Task; tail: string[]; patch: string }>(`/lair/v1/tasks/${encodeURIComponent(id)}`),
    /** Starts a task on `folder` (unset: the workspace); a prompt starting with `@machine` runs it there. */
    startTask: (t: { prompt: string; folder?: string; model?: string; effort?: Effort }) => send<Task>("POST", "/lair/v1/tasks", t),
    /** Applies a finished task's changes; throws, changing nothing, when they clash with the checkout. */
    applyTask: (id: string) => send<Task>("POST", `/lair/v1/tasks/${encodeURIComponent(id)}/apply`),
    discardTask: (id: string) => send<void>("DELETE", `/lair/v1/tasks/${encodeURIComponent(id)}`),
    /** Answers a tool call that is waiting for the user. */
    approve: (callId: string, d: { allow: boolean; always?: boolean }) =>
      send<void>("POST", `/lair/v1/approvals/${encodeURIComponent(callId)}`, d),

    voice: () => get<VoiceStatus>("/lair/v1/voice"),
    /** The words in 16 kHz float samples; `words` and `last` help with names (see `voice::hint`). */
    transcribe: async (pcm: ArrayBuffer, q: { lang: string; words?: string; last?: string }, signal?: AbortSignal) => {
      const query = new URLSearchParams(Object.entries(q).filter(([, v]) => v) as [string, string][]);
      const r = await fetch(`/lair/v1/audio/transcriptions?${query}`, { method: "POST", headers: { ...headers, "content-type": "audio/pcm" }, body: pcm, signal });
      return (await (await check(r)).json()) as { text: string; ms: number };
    },
    /** `text` spoken by the speech model: a stream of mono float samples at `rate`. */
    speech: async (text: string, lang: string, signal: AbortSignal) => {
      const r = await check(await fetch("/lair/v1/audio/speech", { method: "POST", headers: json, body: JSON.stringify({ text, lang }), signal }));
      return { rate: Number(r.headers.get("x-sample-rate")) || 24000, body: r.body! };
    },

    /** Slash commands the composer offers; the server expands them when the message is sent. */
    commands: () => get<SlashCommand[]>("/lair/v1/commands"),
    skills: () => get<Skill[]>("/lair/v1/skills"),
    /** A new skill; the server names it after `d.name`. */
    createSkill: (d: SkillDraft) => send<Skill>("POST", "/lair/v1/skills", d),
    saveSkill: (id: string, d: SkillDraft) => send<Skill>("PUT", `/lair/v1/skills/${encodeURIComponent(id)}`, d),
    toggleSkill: (id: string, enabled: boolean) => send<void>("PATCH", `/lair/v1/skills/${encodeURIComponent(id)}`, { enabled }),
    removeSkill: (id: string) => send<void>("DELETE", `/lair/v1/skills/${encodeURIComponent(id)}`),
    installSkill: (url: string) => send<Skill>("POST", "/lair/v1/skills/install", { url }),
    /** A skill in a `.zip`, read from the user's disk. */
    uploadSkill: (file: File) => upload<Skill>("/lair/v1/skills/upload", one("file", file)),
    skillsIndex: () => get<{ configured: boolean; skills: { entry: IndexEntry; installed: boolean }[] }>("/lair/v1/skills/index"),


    pairing: () => get<Pairing>("/lair/v1/pair"),
    /** A one-time code for the other node; `expires_in` is in seconds. */
    pairCode: () => send<{ code: string; name: string; expires_in: number }>("POST", "/lair/v1/pair/code", {}),
    /** Sends `code` to `node` (a name seen on the LAN, or host:port); answers its name. */
    pair: (code: string, node: string) => send<{ name: string }>("POST", "/lair/v1/pair", { code, node }),
    forgetPair: (name: string) => send<void>("DELETE", `/lair/v1/pair/${encodeURIComponent(name)}`),

    settings: () => get<Settings>("/lair/v1/settings"),
    /** Changes the named settings; `""` clears one, the others stay. */
    saveSettings: (change: Config) => send<void>("PATCH", "/lair/v1/settings", change),
    fileTypes: () => get<FileTypes>("/lair/v1/files"),
    /** Saves a file into the agent's workspace; the answer's `id` goes into the turn. */
    uploadFile: (file: File) => upload<UploadedFile>("/lair/v1/files", one("file", file)),
    /** An attachment as a blob URL: `<img>` can't send the token, so it is fetched here. Revoke when done. */
    fileUrl: async (id: string) => URL.createObjectURL(await (await check(await fetch(`/lair/v1/files/${encodeURIComponent(id)}`, { headers }))).blob()),

    /** Streams one turn. Aborting `signal` disconnects; the server stops and keeps what was generated. */
    async turn(
      id: string,
      input: { content: string; refs: string[]; model: string; effort?: Effort; agent: boolean; plan?: boolean; attachments: UploadedFile[]; system?: string },
      signal: AbortSignal,
      on: (e: TurnEvent) => void,
    ): Promise<void> {
      // fetch and read reject with a TypeError when the connection itself fails; an abort is the caller's own doing.
      const lost = (e: unknown) => {
        throw e instanceof TypeError && !signal.aborted ? new ConnectionLost(T.lost) : e;
      };
      const r = await check(await fetch(`${conv(id)}/messages`, { method: "POST", headers: json, body: JSON.stringify(input), signal }).catch(lost));
      const reader = r.body!.pipeThrough(new TextDecoderStream()).getReader();
      let buf = "";
      for (;;) {
        const { value, done } = await reader.read().catch(lost);
        if (done) return;
        let frames;
        [frames, buf] = takeFrames(buf + value);
        for (const { event, data } of frames) {
          const d = JSON.parse(data);
          if (event === "error") throw new Error(d.message);
          if (event === "stopped") throw new ConnectionLost("the server stopped");
          on({ event, data: d } as TurnEvent);
        }
      }
    },
  };
}
