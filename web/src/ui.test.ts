// Components on a small stand-in for the DOM: enough for React to render into and for tests to press what it
// rendered, not a browser. Layout, real events and focus are out of its reach.
import { afterAll, afterEach, beforeAll, describe, expect, test } from "bun:test";
import type { Api, Change, Config, Conversation, Settings, TurnEvent, WorkspaceInfo } from "./api";

class FakeNode {
  nodeType = 1;
  namespaceURI = "http://www.w3.org/1999/xhtml";
  childNodes: FakeNode[] = [];
  parentNode: FakeNode | null = null;
  attributes: Record<string, string> = {};
  style: Record<string, unknown> = { setProperty() {} };
  data = "";
  value = "";
  open = false;
  options = [];
  resets = 0;
  constructor(public nodeName = "", public ownerDocument?: unknown) {}
  get tagName() {
    return this.nodeName;
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get nextSibling(): FakeNode | null {
    const all = this.parentNode?.childNodes ?? [];
    return all[all.indexOf(this) + 1] ?? null;
  }
  get textContent(): string {
    return this.nodeType === 3 ? this.data : this.childNodes.map((c) => c.textContent).join("");
  }
  set textContent(v: string) {
    this.childNodes = v ? [text(v, this)] : [];
  }
  set nodeValue(v: string) {
    this.data = v;
  }
  insertBefore(c: FakeNode, before: FakeNode | null) {
    c.parentNode?.removeChild(c);
    c.parentNode = this;
    this.childNodes.splice(before ? this.childNodes.indexOf(before) : this.childNodes.length, 0, c);
    return c;
  }
  appendChild(c: FakeNode) {
    return this.insertBefore(c, null);
  }
  removeChild(c: FakeNode) {
    this.childNodes = this.childNodes.filter((x) => x !== c);
    c.parentNode = null;
    return c;
  }
  setAttribute(k: string, v: string) {
    this.attributes[k] = String(v);
  }
  removeAttribute(k: string) {
    delete this.attributes[k];
  }
  addEventListener() {}
  removeEventListener() {}
  contains() {
    return false;
  }
  closest() {
    return null;
  }
  focus() {}
  getBoundingClientRect() {
    return { left: 0, top: 0, width: 0, height: 0, bottom: 0, right: 0, x: 0, y: 0 };
  }
  setSelectionRange() {}
  showModal() {
    this.open = true;
  }
  close() {
    this.open = false;
  }
  reset() {
    this.resets++;
  }
  querySelector(id: string) {
    return all(this).find((n) => `#${n.attributes.id}` === id) ?? null;
  }
}

function text(data: string, parent: FakeNode | null = null) {
  const t = Object.assign(new FakeNode("#text"), { nodeType: 3, data });
  t.parentNode = parent;
  return t;
}

const all = (n: FakeNode): FakeNode[] => [n, ...n.childNodes.flatMap(all)];

/** Every microphone track handed out, and what the next `getUserMedia` waits for. */
const tracks: { live: boolean }[] = [];
let prompt: Promise<void> = Promise.resolve();
/** What lair said aloud. */
const spoken: string[] = [];
/** Feeds samples to the microphone opened last. */
let speak: (samples: Float32Array) => void = () => {};
const win = Object.assign(new EventTarget(), {
  isSecureContext: true,
  getSelection: () => null,
  getComputedStyle: () => ({}),
  HTMLIFrameElement: class {},
  ResizeObserver: class { observe() {} disconnect() {} },
  document: undefined as unknown,
});
const doc = Object.assign(new EventTarget(), {
  nodeType: 9,
  nodeName: "#document",
  visibilityState: "visible",
  documentElement: new FakeNode("HTML"),
  body: new FakeNode("BODY"),
  activeElement: null,
  defaultView: win,
  dialog: false,
  createElement: (t: string) => new FakeNode(t.toUpperCase(), doc),
  createElementNS: (_: string, t: string) => new FakeNode(t, doc),
  createTextNode: (t: string) => text(t),
  querySelector: (q: string): unknown => (q === "dialog[open]" && doc.dialog ? {} : null),
});
win.document = doc;

const wire = { connect: (n: unknown) => n, disconnect() {}, gain: { value: 0 } };
const globals: Record<string, unknown> = {
  window: win,
  document: doc,
  HTMLElement: FakeNode,
  screen: {},
  IS_REACT_ACT_ENVIRONMENT: true,
  localStorage: { items: {} as Record<string, string>, getItem(k: string) { return this.items[k] ?? null; }, setItem(k: string, v: string) { this.items[k] = v; }, removeItem(k: string) { delete this.items[k]; } },
  // Only what the settings forms read: the named fields that are not disabled.
  FormData: class {
    constructor(private form: FakeNode) {}
    get(name: string) {
      const field = all(this.form).find((n) => props(n).name === name && !props(n).disabled);
      return field ? field.value || (props(field).defaultValue ?? "") : null;
    }
  },
  SpeechSynthesisUtterance: class { constructor(public text: string) {} },
  speechSynthesis: {
    speaking: false,
    cancel() {},
    getVoices: () => [{ lang: "en", localService: true }],
    speak(u: { text: string; onend: () => void }) {
      spoken.push(u.text);
      setTimeout(() => u.onend?.());
    },
  },
  AudioContext: class { sampleRate = 16000; destination = wire; audioWorklet = { addModule: async () => {} }; close() {} createMediaStreamSource() { return wire; } createGain() { return wire; } },
  AudioWorkletNode: class {
    port = { onmessage: (_: { data: Float32Array }) => {} };
    constructor() {
      speak = (data) => this.port.onmessage({ data });
    }
    connect = wire.connect;
  },
  navigator: {
    userAgent: "",
    languages: ["en"],
    mediaDevices: {
      getUserMedia: async () => {
        await prompt;
        const track = { live: true, stop() { this.live = false; } };
        tracks.push(track);
        return { getTracks: () => [track] };
      },
    },
  },
};

const before = Object.entries(globals).map(([k]) => [k, Object.getOwnPropertyDescriptor(globalThis, k)] as const);
let React: typeof import("react");
let createRoot: typeof import("react-dom/client").createRoot;
let root: { render: (e: unknown) => void; unmount: () => void } | null = null;
let page: FakeNode;

beforeAll(async () => {
  for (const [k, value] of Object.entries(globals)) Object.defineProperty(globalThis, k, { value, configurable: true, writable: true });
  // React looks for a DOM once, when it is first imported.
  React = await import("react");
  ({ createRoot } = await import("react-dom/client"));
});
afterEach(async () => {
  await React.act(async () => root?.unmount());
  root = null;
  tracks.length = 0;
  spoken.length = 0;
  prompt = Promise.resolve();
  doc.dialog = false;
  (globals.localStorage as { items: object }).items = {};
});
afterAll(() => {
  for (const [k, d] of before) d ? Object.defineProperty(globalThis, k, d) : delete (globalThis as Record<string, unknown>)[k];
});

async function show(component: unknown, p: object) {
  if (!root) {
    page = new FakeNode("DIV", doc);
    root = createRoot(page as never) as typeof root;
  }
  await React.act(async () => root!.render(React.createElement(component as never, p)));
  await idle();
}
/** Lets promises and short timers finish. */
const idle = (ms = 5) => React.act(() => new Promise<void>((r) => setTimeout(r, ms)));
/** What React rendered the node with; nothing for text. */
const props = (n: FakeNode): Record<string, any> => (n as never)[Object.keys(n).find((k) => k.startsWith("__reactProps$"))!] ?? {};
const find = (hit: (p: Record<string, any>, n: FakeNode) => boolean) => all(page).find((n) => hit(props(n), n));
const byClass = (c: string) => find((p) => String(p.className ?? "").split(" ").includes(c));
const byLabel = (l: string) => find((p) => p["aria-label"] === l)!;
const button = (label: string) => find((_, n) => n.nodeName === "BUTTON" && n.textContent.trim() === label)!;
async function on(n: FakeNode, handler: string, event: object = {}) {
  await React.act(async () => void props(n)[handler]({ preventDefault() {}, currentTarget: n, target: n, ...event }));
  await idle();
}
const click = (n: FakeNode) => on(n, "onClick");
const draft = () => props(find((_, n) => n.nodeName === "TEXTAREA")!).value as string;
const type = (value: string) => on(find((_, n) => n.nodeName === "TEXTAREA")!, "onChange", { target: { value, selectionStart: value.length } });
const submit = () => on(byClass("composer")!, "onSubmit");
async function key(event: "keydown" | "keyup", code = "Space") {
  await React.act(async () => void win.dispatchEvent(Object.assign(new Event(event, { cancelable: true }), { code })));
  await idle();
}

const never = new Promise<never>(() => {});
/** An API where every call hangs unless the test answers it. */
const api = (calls: object) =>
  new Proxy(calls as Api, { get: (o, k) => (o as never)[k] ?? (() => never) });

const WS: WorkspaceInfo = { path: "/home/u/lair-workspace", branch: null, added: 0, removed: 0, files: 0 };
const MODEL = { id: "m", thinks: false, loaded: true };
const VOICE = { stt: "ears", tts: null, gpu: false, suggested: { stt: { repo: "", file: "" }, tts: { repo: "", file: "" } } };

/** The chat as App holds it: the mode and the folder live outside. */
async function chat(calls: object, p: { mode?: "chat" | "code"; folder?: string | null; conversationId?: string } = {}) {
  const { Chat } = await import("./Chat");
  const { newSignal } = await import("./Orb");
  const signal = { current: newSignal() };
  const answers = api({
    models: async () => [MODEL],
    commands: async () => [],
    voice: async () => VOICE,
    workspace: async () => WS,
    create: async () => ({ id: "c1" }),
    checkpoints: async () => [],
    changes: async () => [],
    ...calls,
  });
  const nothing = () => {};
  function App() {
    const [mode, setMode] = React.useState(p.mode ?? "code");
    const [folder, setFolder] = React.useState(p.folder ?? null);
    return React.createElement(Chat, {
      api: answers, models: [MODEL], fileTypes: { documents: [], images: [] }, defaultEffort: "medium", hardware: null, peerCount: 0,
      mode, onMode: setMode, status: null, sidebarOpen: true, onToggleSidebar: nothing, chatTitle: null, onOpen: nothing,
      conversationId: p.conversationId ?? null, conversations: [] as Conversation[], signal, onCreated: nothing, onTurnEnd: nothing,
      onNew: nothing, onAuthLost: nothing, onPrivacy: nothing, folder, onPickFolder: nothing, onFolderGone: () => setFolder(null),
    });
  }
  await show(App, {});
}

const live = () => tracks.filter((t) => t.live).length;
const pressed = (c: string) => props(byClass(c)!)["aria-pressed"];
const tone = (seconds: number, level: number) => Float32Array.from({ length: seconds * 16000 }, (_, i) => level * Math.sin((i / 16000) * 2 * Math.PI * 220));
/** One utterance into hands-free mode: quiet, speech, quiet. */
async function talk() {
  for (const part of [tone(0.5, 0.001), tone(1, 0.3), tone(1.2, 0.001)])
    for (let i = 0; i < part.length; i += 4096) await React.act(async () => speak(part.subarray(i, i + 4096)));
  await idle();
}

describe("voice in the chat", () => {
  test("voice mode outlives the first message of a new conversation", async () => {
    const systems: unknown[] = [];
    await chat({ turn: async (_: string, t: { system?: string }) => void systems.push(t.system) });
    await click(byClass("voice-mode")!);
    expect([live(), pressed("voice-mode")]).toEqual([1, true]);
    await type("hello");
    await submit();
    expect(systems).toHaveLength(1);
    expect([live(), pressed("voice-mode")]).toEqual([1, true]);
  });

  test("starting twice while the microphone opens opens it once", async () => {
    let allow = () => {};
    prompt = new Promise((r) => (allow = r));
    await chat({});
    await click(byClass("voice-mic")!);
    await click(byClass("voice-mic")!);
    await click(byClass("voice-mode")!);
    allow();
    await idle();
    expect([tracks.length, pressed("voice-mic")]).toEqual([1, true]);
    await click(byClass("voice-mic")!);
    expect(live()).toBe(0);
  });

  test("a microphone that opens after the chat was left closes at once", async () => {
    let allow = () => {};
    prompt = new Promise((r) => (allow = r));
    await chat({});
    await click(byClass("voice-mic")!);
    await React.act(async () => root!.unmount());
    root = null;
    allow();
    await new Promise((r) => setTimeout(r, 5));
    expect([tracks.length, live()]).toEqual([1, 0]);
  });

  test("holding Space stops recording when the window loses the key-up", async () => {
    await chat({ transcribe: async () => ({ text: "hi", ms: 1 }) });
    await key("keydown");
    expect(live()).toBe(1);
    await React.act(async () => void win.dispatchEvent(new Event("blur")));
    await idle();
    expect([live(), draft()]).toEqual([0, "hi"]);
  });

  test("Space behind an open dialog doesn't listen", async () => {
    await chat({});
    doc.dialog = true;
    await key("keydown");
    expect(tracks.length).toBe(0);
  });

  test("dictation adds to the typed draft, and is gone from the composer once sent", async () => {
    await chat({ transcribe: async () => ({ text: "hello there", ms: 1 }), turn: async () => {} });
    await type("my long typed draft");
    await click(byClass("voice-mic")!);
    await click(byClass("voice-mic")!);
    expect(draft()).toBe("my long typed draft hello there");
    await submit();
    expect(draft()).toBe("");
  });

  const call = { id: "t1", name: "run_command", label: "Run", subject: "ls", arguments: {}, needs_approval: true };
  /** A turn that asks for `call` and stays open; `emit` sends what comes next. */
  async function asking(agentMode: string, calls: object = {}) {
    const approvals: [string, boolean][] = [];
    const sent: string[] = [];
    let emit: (e: TurnEvent) => void = () => {};
    localStorage.setItem("lair.agentMode", agentMode);
    localStorage.setItem("lair.voice", JSON.stringify({ approvals: true }));
    await chat({
      turn: (_: string, t: { content: string }, stop: AbortSignal, f: typeof emit) => {
        emit = f;
        sent.push(t.content);
        if (sent.length === 1) f({ event: "tool_call", data: call });
        return new Promise((_, no) => stop.addEventListener("abort", () => no(new Error("stopped"))));
      },
      approve: async (id: string, d: { allow: boolean }) => void approvals.push([id, d.allow]),
      ...calls,
    });
    await click(byClass("voice-mode")!);
    await type("list the files");
    await submit();
    return { approvals, sent, emit: (e: TurnEvent) => React.act(async () => emit(e)) };
  }

  test("in Auto mode nothing is asked aloud; otherwise it is", async () => {
    const auto = await asking("auto");
    expect(auto.approvals).toEqual([["t1", true]]);
    expect(spoken).toEqual(["Run ls"]);
    await React.act(async () => root!.unmount());
    root = null;
    const agent = await asking("agent");
    expect(agent.approvals).toEqual([]);
    expect(spoken.at(-1)).toBe("Run ls? Say yes, no or always.");
  });

  test("a spoken refusal that contains a yes never approves", async () => {
    const { approvals } = await asking("agent", { transcribe: async () => ({ text: "Do not run it.", ms: 1 }) });
    await talk();
    expect(approvals).toEqual([["t1", false]]);
  });

  test("once the turn is stopped, what is said next is a message and not an answer", async () => {
    const { approvals, sent } = await asking("agent", { transcribe: async () => ({ text: "Yes", ms: 1 }) });
    await click(byLabel("Stop answer"));
    await talk();
    expect([approvals, sent]).toEqual([[], ["list the files", "Yes"]]);
  });

  test("a yes to one call never approves the next one, asked while it was transcribed", async () => {
    let heard = (_: { text: string; ms: number }) => {};
    const { approvals, emit } = await asking("agent", { transcribe: () => new Promise((r) => (heard = r)) });
    await talk();
    await emit({ event: "tool_result", data: { id: "t1", status: "ok", output: "" } });
    await emit({ event: "tool_call", data: { ...call, id: "t2", subject: "rm -r x" } });
    await React.act(async () => heard({ text: "Yes.", ms: 1 }));
    await idle();
    expect(approvals).toEqual([]);
  });
});

describe("the chat", () => {
  const background = () => byLabel("Run in background");

  test("a background task that can't start leaves the prompt", async () => {
    let refuse = (_: Error) => {};
    await chat({ startTask: () => new Promise((_, no) => (refuse = no)) });
    await type("a long careful prompt");
    await click(background());
    expect(props(background()).disabled).toBe(true);
    await React.act(async () => refuse(new Error("the workspace needs to be a git repository")));
    await idle();
    expect(draft()).toBe("a long careful prompt");
    expect(page.textContent).toContain("the workspace needs to be a git repository");
  });

  test("one that starts takes it", async () => {
    await chat({ startTask: async () => ({}), tasks: async () => [] });
    await type("a long careful prompt");
    await click(background());
    expect(draft()).toBe("");
  });

  test("a saved folder that is gone gives way to lair's workspace, also for what is sent", async () => {
    const created: unknown[] = [];
    let turns = 0;
    await chat(
      {
        workspace: async (q: { path?: string | null } = {}) => {
          if (q.path) throw new Error("/gone doesn't exist");
          return WS;
        },
        create: async (c: { workspace?: string }) => (created.push(c.workspace), { id: "c1" }),
        turn: async () => void turns++,
      },
      { folder: "/gone" },
    );
    expect(byClass("hero-title")!.textContent).toContain("lair-workspace");
    expect(page.textContent).toContain("/gone doesn't exist");
    await type("do it");
    await submit();
    expect([created, turns]).toEqual([[undefined], 1]);
  });

  test("a connection that fails says nothing about the saved folder", async () => {
    let asked = "";
    await chat(
      {
        workspace: async (q: { path?: string | null } = {}) => {
          if (q.path) throw new TypeError("Failed to fetch");
          return WS;
        },
        create: async (c: { workspace: string }) => ((asked = c.workspace), { id: "c1" }),
      },
      { folder: "/home/u/project" },
    );
    await type("do it");
    await submit();
    expect(asked).toBe("/home/u/project");
  });

  test("a Code conversation opened from Chat mode lists its changed files", async () => {
    await chat(
      {
        read: async () => ({ conversation: { id: "c1", agent: true }, messages: [] }),
        changes: async (): Promise<Change[]> => [{ path: "src/a.rs", before: "a", after: "b", binary: false }],
      },
      { mode: "chat", conversationId: "c1" },
    );
    expect(byClass("ws-file")?.textContent).toContain("src/a.rs");
  });
});

describe("changes", () => {
  test("a file is diffed once, not on every render", async () => {
    const { ChangesPanel } = await import("./agent/ChangesPanel");
    let reads = 0;
    const file = { path: "a.txt", get before() { return reads++, "one\n"; }, after: "two\n", binary: false };
    const p = { files: [file], busy: false, onRevert: async () => {} };
    await show(ChangesPanel, p);
    await show(ChangesPanel, { ...p });
    expect(reads).toBe(1);
  });

  test("a kept hunk stays kept when the diff is read again, also once a hunk above is taken back", async () => {
    const { ChangesContext, FileDiff } = await import("./agent/DiffView");
    const lines = Array.from({ length: 20 }, (_, i) => `line ${i}`);
    const file = (...changed: number[]) => lines.flatMap((l, i) => (changed.includes(i) ? [l, `new ${i}`] : [l])).join("\n");
    let after = file(1, 17);
    const step = { id: "t1", name: "edit_file", status: "ok", arguments: {} };
    const at = (version: number) =>
      React.createElement(ChangesContext.Provider, {
        value: { version, files: [], reject: async () => {}, load: async () => ({ path: "a", before: file(), after, binary: false }) },
        children: React.createElement(FileDiff, { step: step as never }),
      });
    const View = ({ version }: { version: number }) => at(version);
    await show(View, { version: 1 });
    const keeps = () => all(page).filter((n) => n.nodeName === "BUTTON" && n.textContent === "Keep");
    expect(keeps()).toHaveLength(2);
    await click(keeps()[1]);
    await show(View, { version: 2 });
    expect([keeps().length, page.textContent.includes("Kept")]).toEqual([1, true]);
    after = file(17);
    await show(View, { version: 3 });
    expect([keeps().length, page.textContent.includes("Kept")]).toEqual([0, true]);
  });
});

describe("settings", () => {
  const settings = {
    saved: { verify: "cargo check" },
    flags: {},
    tailscale: { socket: false, status: null },
    discovered: [],
    system: { reasoning: "medium", sandbox: { mode: "auto", active: false, backend: null, detail: "" }, cloud: [], addr: "", models: [] },
  } as unknown as Settings;

  async function panel(saveSettings: (c: Config) => Promise<void>, tab: string) {
    const { SettingsPanel } = await import("./settings/SettingsPanel");
    await show(SettingsPanel, { api: api({ settings: async () => settings, saveSettings }), open: true, tab, onClose() {}, onModelsChanged() {} });
  }
  const formWith = (id: string) => {
    let n: FakeNode | null = find((p) => p.id === id)!;
    while (n!.nodeName !== "FORM") n = n!.parentNode;
    return n!;
  };
  const field = (id: string) => find((p) => p.id === id)!;

  test("General names the settings only this machine may change only when they changed", async () => {
    const saved: Config[] = [];
    await panel(async (c) => void saved.push(JSON.parse(JSON.stringify(c))), "general");
    field("set-searxng").value = "http://localhost:8888";
    await on(formWith("set-searxng"), "onSubmit");
    field("set-sandbox").value = "strict";
    field("set-verify").value = "make";
    await on(formWith("set-searxng"), "onSubmit");
    expect(Object.keys(saved[0]).sort()).toEqual(["reasoning", "searxng"]);
    expect(saved[1]).toMatchObject({ sandbox: "strict", verify: "make" });
  });

  test("a pasted token and a new provider stay in their forms until they are saved", async () => {
    let refuse = true;
    const save = async () => {
      if (refuse) throw new Error("no");
    };
    await panel(save, "general");
    field("set-hf-token").value = "hf_pasted";
    await on(formWith("set-hf-token"), "onSubmit");
    expect(field("set-hf-token").value).toBe("hf_pasted");
    refuse = false;
    await on(formWith("set-hf-token"), "onSubmit");
    expect(field("set-hf-token").value).toBe("");

    await click(button("Models"));
    refuse = true;
    await on(formWith("cloud-key"), "onSubmit");
    expect(formWith("cloud-key").resets).toBe(0);
    refuse = false;
    await on(formWith("cloud-key"), "onSubmit");
    expect(formWith("cloud-key").resets).toBe(1);
  });
});
