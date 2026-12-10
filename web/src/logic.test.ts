import { expect, test } from "bun:test";
import { takeFrames } from "./api";

test("takeFrames keeps a partial frame for the next read and reads event names", () => {
  const [frames, rest] = takeFrames('event: lair.skill\ndata: {"id":"3d"}\n\ndata: {"a":1}\n\ndata: [DO');
  expect(frames).toEqual([
    { event: "lair.skill", data: '{"id":"3d"}' },
    { event: "message", data: '{"a":1}' },
  ]);
  const [more] = takeFrames(rest + "NE]\n\n");
  expect(more).toEqual([{ event: "message", data: "[DONE]" }]);
});

import { mentionAt, slashQuery } from "./conversations/mention";

test("slashQuery reads a command name only while it is being typed", () => {
  expect(slashQuery("/")).toBe("");
  expect(slashQuery("/rev")).toBe("rev");
  expect(slashQuery("/review 42")).toBeNull();
  expect(slashQuery("see /usr")).toBeNull();
});

test("mentionAt finds the @query being typed before the caret", () => {
  expect(mentionAt("veja @pão", 9)).toEqual({ start: 5, query: "pão" });
  expect(mentionAt("@", 1)).toEqual({ start: 0, query: "" });
  expect(mentionAt("email a@b.com", 13)).toBeNull();
  expect(mentionAt("veja @pão e mais", 16)).toBeNull();
  expect(mentionAt("veja @pão e mais", 9)).toEqual({ start: 5, query: "pão" });
});

import { fromStored } from "./parts";
import type { StoredMessage } from "./api";

test("fromStored groups the assistant and tool messages after a question into one reply", () => {
  const m = (role: StoredMessage["role"], content: string, extra: Partial<StoredMessage> = {}): StoredMessage => ({
    id: 0, role, content, reasoning: null, skill: null, tool: null, refs: [], attachments: [], created: 0, ...extra,
  });
  const turns = fromStored([
    m("user", "liste", { created: 100 }),
    m("assistant", "Vou olhar.", { reasoning: "plano", created: 101 }),
    m("tool", "a.md", { created: 103, tool: { id: "t1", name: "list_dir", arguments: { path: "." }, status: "ok", raw: "[list_dir(path='.')]" } }),
    m("assistant", "Há a.md.", { created: 145 }),
    m("summary", "The user asked: liste"),
    m("user", "obrigado"),
  ]);
  expect(turns.map((t) => t.role)).toEqual(["user", "assistant", "user"]);
  const reply = turns[1];
  if (reply.role !== "assistant") throw new Error("expected a reply");
  expect(reply.reasoning).toBe("plano");
  expect(reply.workMs).toBe(45_000);
  expect(reply.parts.map((p) => p.kind)).toEqual(["text", "tool", "text"]);
  expect(reply.parts[1]).toMatchObject({ kind: "tool", step: { name: "list_dir", status: "ok", output: "a.md" } });
});

import { contextPercent } from "./Controls";

test("contextPercent is a whole percent of the window, capped at 100", () => {
  expect(contextPercent(1638, 8192)).toBe(20);
  expect(contextPercent(9000, 8192)).toBe(100);
  expect(contextPercent(10, 0)).toBe(0);
});

import { groupByNode, quantOf } from "./models";

test("quantOf reads the quantization from GGUF file names", () => {
  expect(quantOf("Qwen3-4B-Q4_K_M")).toBe("Q4_K_M");
  expect(quantOf("gemma-3-4b-it-q8_0")).toBe("Q8_0");
  expect(quantOf("Llama-3.2-3B-Instruct-IQ4_XS")).toBe("IQ4_XS");
  expect(quantOf("model-BF16")).toBe("BF16");
  expect(quantOf("Qwen3-4B")).toBeNull();
});

test("groupByNode puts this machine first and keeps each node's order", () => {
  const m = (id: string, node?: string) => ({ id, node, thinks: false, loaded: false });
  const groups = groupByNode([m("a@x", "x"), m("b"), m("c@y", "y"), m("d")]);
  expect(groups.map(([n, ms]) => [n, ms.map((x) => x.id)])).toEqual([
    [null, ["b", "d"]],
    ["x", ["a@x"]],
    ["y", ["c@y"]],
  ]);
  expect(groupByNode([m("a@x", "x")]).map(([n]) => n)).toEqual(["x"]);
});

import { citedIn, linkCitations, parseSources, sourcesOf } from "./agent/sources";

const searchOutput = JSON.stringify([
  { n: 1, title: "Um", url: "https://www.a.com/x", snippet: "s" },
  { n: 2, title: "Dois", url: "https://b.org", snippet: "" },
  { n: 3, title: "Mau", url: "javascript:alert(1)", snippet: "" },
]);

test("parseSources keeps numbered http(s) results and ignores anything else", () => {
  expect(parseSources(searchOutput).map((s) => s.n)).toEqual([1, 2]);
  expect(parseSources("nenhum resultado")).toEqual([]);
  expect(parseSources("[não é json")).toEqual([]);
});

test("linkCitations links known sources only, outside code", () => {
  const known = sourcesOf([
    { kind: "tool", step: { id: "a", name: "web_search", label: "", subject: "", arguments: {}, needsApproval: false, status: "ok", output: searchOutput } },
  ]);
  expect(linkCitations("Fato [1]. Outro [1, 2]. Falso [9].", known)).toBe("Fato [1](#src-1). Outro [1](#src-1)[2](#src-2). Falso [9].");
  expect(linkCitations("Use `a[1]` e\n```\nb[2]\n```\nok [2]", known)).toBe("Use `a[1]` e\n```\nb[2]\n```\nok [2](#src-2)");
  expect(linkCitations("já é [1](https://x)", known)).toBe("já é [1](https://x)");
  expect(citedIn("b [2] a [1] de novo [2]", known)).toEqual([2, 1]);
  expect(linkCitations("[1]", new Map())).toBe("[1]");
});

import { bareName } from "./models";

test("bareName drops a trailing quantization only", () => {
  expect(bareName("Qwen3-4B-Q4_K_M")).toBe("Qwen3-4B");
  expect(bareName("gemma-3-4b-it-q8_0")).toBe("gemma-3-4b-it");
  expect(bareName("Qwen3-4B")).toBe("Qwen3-4B");
});

import { AUTO, chatModels } from "./api";
import { displayName, quantLabel, speedLabel, thousands } from "./models";

test("chatModels leaves embedding models out and puts Auto first", () => {
  const models = chatModels([
    { id: "qwen", thinks: true, loaded: true },
    { id: "bge-m3", thinks: false, loaded: false, embedding: true },
    { id: "Qwen3-ASR-0.6B", thinks: true, loaded: false, speech: "stt" },
    { id: "eyes@doom", node: "doom", thinks: false, loaded: false, vision: true },
  ]);
  expect(models.map((m) => m.id)).toEqual([AUTO, "qwen", "eyes@doom"]);
  expect(models[0].thinks).toBe(true);
  expect(models[0].vision).toBe(false); // images never leave this machine, and no local model sees them
  expect(chatModels([]).map((m) => m.id)).toEqual([AUTO]);
  expect(displayName(models[0])).toBe("Auto");
  expect(displayName({ id: "Qwen3-8B-Q4_K_M", thinks: true, loaded: false })).toBe("Qwen3-8B");
});

test("speedLabel marks an estimate and hides an unknown speed", () => {
  expect(speedLabel(23.4, true)).toBe("23 tok/s");
  expect(speedLabel(23.4)).toBe("~23 tok/s");
  expect(speedLabel(4.26, true)).toBe("4.3 tok/s");
  expect(speedLabel(0)).toBeNull();
  expect(speedLabel(undefined)).toBeNull();
});


test("quantLabel trusts the GGUF, then reads the file name of any part", () => {
  expect(quantLabel("m-Q8_0.gguf", "Q4_K_M")).toBe("Q4_K_M");
  expect(quantLabel("big-Q6_K-00001-of-00003.gguf")).toBe("Q6_K");
  expect(quantLabel("plain")).toBeNull();
});

test("thousands shortens counts past 999, with a decimal under 10k", () => {
  expect([999, 1000, 9_940, 10_000, 33_400].map(thousands)).toEqual(["999", "1.0k", "9.9k", "10k", "33k"]);
});

import { bucketOf, groupByDay } from "./conversations/groups";

test("history groups by local calendar day: today, yesterday, the 7 days before, older", () => {
  const now = new Date(2026, 11, 9, 0, 30); // just past midnight, so "an hour ago" is yesterday
  const at = (y: number, mo: number, d: number, h = 12) => new Date(y, mo, d, h).getTime() / 1000;
  expect(bucketOf(at(2026, 11, 9, 0), now)).toBe("today");
  expect(bucketOf(at(2026, 11, 8, 23), now)).toBe("yesterday");
  expect(bucketOf(at(2026, 11, 8, 0), now)).toBe("yesterday");
  expect(bucketOf(at(2026, 11, 2), now)).toBe("week");
  expect(bucketOf(at(2026, 11, 1, 23), now)).toBe("older");
  expect(bucketOf(0, now)).toBe("today");
  const groups = groupByDay([{ updated: at(2026, 10, 1) }, { updated: at(2026, 11, 9, 0) }, { updated: at(2026, 10, 2) }], now);
  expect(groups.map(([b, xs]) => [b, xs.length])).toEqual([["today", 1], ["older", 2]]);
});

import { pressed } from "./keys";

test("a shortcut needs its modifier and exactly its Shift", () => {
  const e = (key: string, mods: { ctrl?: boolean; meta?: boolean; shift?: boolean } = {}) => ({
    key, ctrlKey: !!mods.ctrl, metaKey: !!mods.meta, shiftKey: !!mods.shift, altKey: false,
  });
  // bun runs without a navigator, so Ctrl is the modifier.
  expect(pressed(e("k", { ctrl: true }), { key: "K" })).toBe(true);
  expect(pressed(e("k"), { key: "K" })).toBe(false);
  expect(pressed(e("O", { ctrl: true, shift: true }), { key: "O", shift: true })).toBe(true);
  expect(pressed(e("o", { ctrl: true }), { key: "O", shift: true })).toBe(false);
  expect(pressed(e("K", { ctrl: true, shift: true }), { key: "K" })).toBe(false);
});

import { lspErrors } from "./agent/ToolCard";

test("lspErrors counts the language server's errors lair added to a tool result", () => {
  const out = "a.rs written (3 lines)\n[lsp] rust-analyzer: 2 errors in a.rs (1 new with this change)\na.rs:1:5: error: x\n[lsp] clangd: 1 error, 2 warnings in b.c";
  expect(lspErrors(out)).toBe(3);
  expect(lspErrors("[lsp] clangd: no errors in a.c")).toBe(0);
  expect(lspErrors(undefined)).toBe(0);
});
