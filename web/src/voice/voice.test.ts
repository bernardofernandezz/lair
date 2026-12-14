import { expect, test } from "bun:test";
import { concat, downsample, Endpointer, pcmBytes, RATE, rms } from "./audio";
import { approval, parseDecision } from "./decide";
import { step, type Phase } from "./loop";
import { orLocal } from "./player";
import { Chunker, speakable } from "./speak";

const tone = (seconds: number, level: number) => {
  const out = new Float32Array(Math.round(seconds * RATE));
  for (let i = 0; i < out.length; i++) out[i] = level * Math.sin((i / RATE) * 2 * Math.PI * 220);
  return out;
};

test("downsample keeps the duration and the level of a 48 kHz tone", () => {
  const input = new Float32Array(48000).fill(0.5);
  const out = downsample(input, 48000);
  expect(out.length).toBe(16000);
  expect(out[100]).toBeCloseTo(0.5);
  expect(downsample(input, 16000)).not.toBe(input);
  expect(rms(new Float32Array(4))).toBe(0);
});

test("the endpointer finds one utterance with its pre-roll and ignores a click", () => {
  const ep = new Endpointer();
  const click = concat([tone(1, 0.001), tone(0.06, 0.3), tone(1, 0.001)]);
  expect(ep.push(click).utterance === null).toBe(true);
  let onset = false;
  let utterance: Float32Array | null = null;
  for (const part of [tone(0.5, 0.001), tone(1.2, 0.2), tone(1, 0.001)]) {
    for (let i = 0; i < part.length; i += 4096) {
      const r = ep.push(part.subarray(i, i + 4096));
      onset ||= r.onset;
      utterance ??= r.utterance;
    }
  }
  expect(onset).toBe(true);
  // 1.2 s of speech, about 300 ms before it and 700 ms of trailing quiet.
  expect(utterance!.length / RATE).toBeGreaterThan(1.9);
  expect(utterance!.length / RATE).toBeLessThan(2.4);
});

test("a raised bar keeps quieter sound from counting as speech", () => {
  const ep = new Endpointer();
  ep.boost = 4;
  expect(ep.push(concat([tone(1, 0.02), tone(1, 0.001)])).utterance === null).toBe(true);
});

test("pcmBytes writes little-endian floats", () => {
  const view = new DataView(pcmBytes(new Float32Array([0.5, -1])));
  expect([view.getFloat32(0, true), view.getFloat32(4, true)]).toEqual([0.5, -1]);
});

test("speakable drops markup, links, URLs and tables but keeps short inline code", () => {
  expect(speakable("**Done.** See [the docs](https://x.y) at https://x.y/z")).toBe("Done. See the docs at");
  expect(speakable("- run `cargo test`\n| a | b |\n|---|---|")).toBe("run cargo test");
  expect(speakable("## Next steps")).toBe("Next steps");
});

test("the chunker speaks whole sentences as they complete and leaves code on screen", () => {
  const c = new Chunker();
  expect(c.push("I read the file. It has")).toEqual(["I read the file."]);
  expect(c.push(" two bugs:\n``")).toEqual(["It has two bugs:"]);
  expect(c.push("`rust\nfn main() {}\n```\nFixed them")).toEqual([]);
  expect(c.push("! Want me to run the tests?")).toEqual(["Fixed them!"]);
  expect(c.flush()).toEqual(["Want me to run the tests?"]);
});

test("the chunker cuts a long sentence at a space instead of waiting for its end", () => {
  const c = new Chunker();
  const out = c.push("word ".repeat(50));
  expect(out.length).toBe(1);
  expect(out[0].length).toBeLessThanOrEqual(160);
});

test("spoken answers to an approval are read in Portuguese, English and more, and doubt decides nothing", () => {
  expect(parseDecision("Sim, pode.")).toBe("yes");
  expect(parseDecision("Yes please")).toBe("yes");
  expect(parseDecision("não")).toBe("no");
  expect(parseDecision("No.")).toBe("no");
  expect(parseDecision("sempre")).toBe("always");
  expect(parseDecision("yes, always")).toBe("always");
  expect(parseDecision("はい")).toBe("yes");
  expect(parseDecision("yes no")).toBeNull();
  expect(parseDecision("what does it do?")).toBeNull();
  expect(parseDecision("")).toBeNull();
  // Told apart in no time, however often a word repeats.
  const started = performance.now();
  expect(parseDecision("pode sim ".repeat(40) + "talvez")).toBeNull();
  expect(performance.now() - started).toBeLessThan(500);
});

test("a speech model that fails leaves the sentence to the system's voice in auto mode only", async () => {
  const on = new AbortController().signal;
  const failed = () => Promise.reject(new Error("out of memory"));
  expect(await orLocal(Promise.resolve("audio"), true, on)).toBe("audio");
  expect(await orLocal(failed(), true, on)).toBe(null);
  await expect(orLocal(failed(), false, on)).rejects.toThrow("out of memory");
  const off = new AbortController();
  off.abort();
  await expect(orLocal(failed(), true, off.signal)).rejects.toThrow(); // interrupted: say nothing
});

test("only an utterance that says nothing but yes approves", () => {
  const said = (lang: string, ...texts: string[]) => texts.map((t) => parseDecision(t, lang));
  const refusals = ["Do not run it.", "Do not do it.", "Don't run it", "Never run it", "Never do it", "Please do not allow", "Wait, not ok"];
  expect(said("en", ...refusals)).toEqual(refusals.map(() => "no"));
  expect(said("en", "I'm not sure", "Not yet, ok?", "OK?", "yes, but not that one", "not always", "thank you", "I said yes before")).toEqual(Array(7).fill(null));
  expect(said("en", "Yes. Do it.", "Okay, go ahead, please")).toEqual(["yes", "yes"]);
  // A yes inside another word, and words that are a yes only in another language.
  expect(said("ru", "Когда это", "Куда", "да нет")).toEqual([null, null, null]);
  expect(said("ru", "Никогда", "Нет", "Да", "Да, пожалуйста", "Всегда")).toEqual(["no", "no", "yes", "yes", "always"]);
  expect(said("pt-BR", "Sai da pasta", "Já chega", "Espera, já volto", "Já")).toEqual([null, null, null, null]);
  expect(said("es", "Ya", "Ya basta", "Sí")).toEqual([null, null, "yes"]);
  expect(said("de", "Ja, bitte", "Nein")).toEqual(["yes", "no"]);
  expect(said("fr", "D'accord", "Oui, s'il vous plaît", "Jamais")).toEqual(["yes", "yes", "no"]);
  expect(said("id", "Ya", "Jangan")).toEqual(["yes", "no"]);
  expect(said("tr", "Evet", "Hayır", "HAYIR", "Her zaman")).toEqual(["yes", "no", "no", "always"]);
  expect(said("hi", "जी हाँ", "नहीं", "यहाँ")).toEqual(["yes", "no", null]);
  expect(said("ar", "نعم", "لا", "دائمًا")).toEqual(["yes", "no", "always"]);
  expect(said("ja", "はい、お願いします", "いいえ", "はいじゃない")).toEqual(["yes", "no", null]);
  expect(said("ko", "네", "아니요", "네가 뭔데")).toEqual(["yes", "no", null]);
  expect(said("zh-CN", "是的", "不可以", "是不是", "好像不对", "是吗")).toEqual(["yes", "no", null, null, null]);
});

test("voice never grants always for a risky tool, and silence never approves", () => {
  expect(approval("read_file", "always")).toEqual({ allow: true, always: true });
  expect(approval("delete_file", "always")).toBeNull();
  expect(approval("mcp__git__push", "always")).toBeNull();
  expect(approval("run_command", "yes")).toEqual({ allow: true, always: false });
  expect(approval("run_command", "no")).toEqual({ allow: false, always: false });
  expect(approval("write_file", null)).toBeNull();
});

test("hands-free goes round listening, transcribing, thinking, speaking, and an interruption listens again", () => {
  let p: Phase = "idle";
  const go = (e: Parameters<typeof step>[1]) => (p = step(p, e, true));
  go({ type: "listen" });
  go({ type: "heard" });
  expect(p).toBe("transcribing");
  go({ type: "transcript", sent: true });
  expect(p).toBe("thinking");
  go({ type: "speak" });
  go({ type: "interrupt" });
  expect(p).toBe("listening");
  go({ type: "heard" });
  go({ type: "transcript", sent: false });
  expect(p).toBe("listening");
  go({ type: "heard" });
  go({ type: "transcript", sent: true });
  go({ type: "ask" });
  expect(p).toBe("asking");
  go({ type: "answered" });
  expect(p).toBe("thinking");
  go({ type: "ask" });
  go({ type: "heard" });
  go({ type: "transcript", sent: true });
  go({ type: "done", playing: true });
  expect(p).toBe("speaking");
  go({ type: "done", playing: false });
  expect(p).toBe("listening");
});

test("push-to-talk ends idle and ignores stray events", () => {
  expect(step("transcribing", { type: "transcript", sent: false }, false)).toBe("idle");
  expect(step("speaking", { type: "done", playing: false }, false)).toBe("idle");
  expect(step("idle", { type: "ask" }, false)).toBe("idle");
  expect(step("idle", { type: "heard" }, false)).toBe("idle");
});
