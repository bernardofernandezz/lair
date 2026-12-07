import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { AUTO, type Hardware, type ModelInfo } from "./api";
import { buildTelemetry, compactGpu, type TelemetryLabels } from "./telemetry";

const EN: TelemetryLabels = {
  backend: { cuda: "CUDA", vulkan: "Vulkan", metal: "Metal", cpu: "CPU" },
  threads: (n) => `${n} ${n === 1 ? "thread" : "threads"}`,
  localModels: (n) => `${n} local ${n === 1 ? "model" : "models"}`,
  nodes: (n) => `${n} tailnet ${n === 1 ? "node" : "nodes"}`,
};

const model = (id: string, extra: Partial<ModelInfo> = {}): ModelInfo => ({
  id,
  thinks: false,
  loaded: false,
  ...extra,
});

const hw = (overrides: Partial<Hardware> = {}): Hardware => ({
  cpu: "AMD Ryzen 9 7950X",
  cores: 32,
  ram: 64e9,
  ram_free: 48e9,
  gpus: [],
  vram: 0,
  vram_free: 0,
  backend: "cpu",
  wsl: false,
  ...overrides,
});

describe("compactGpu", () => {
  test("strips NVIDIA, AMD, Intel and Apple vendor prefixes and trademark symbols", () => {
    expect(compactGpu("NVIDIA GeForce RTX 4090")).toBe("RTX 4090");
    expect(compactGpu("NVIDIA GeForce GTX 1080 Ti")).toBe("GTX 1080 Ti");
    expect(compactGpu("NVIDIA RTX A6000")).toBe("RTX A6000");
    expect(compactGpu("AMD Radeon RX 7900 XTX")).toBe("RX 7900 XTX");
    expect(compactGpu("AMD Radeon(TM) RX 7800 XT")).toBe("RX 7800 XT");
    expect(compactGpu("Intel(R) Arc(TM) A770 Graphics")).toBe("Arc A770 Graphics");
    expect(compactGpu("Intel(R) UHD Graphics 770")).toBe("UHD Graphics 770");
    expect(compactGpu("Intel(R) Iris(R) Xe Graphics")).toBe("Iris Xe Graphics");
    expect(compactGpu("Apple M3 Max")).toBe("M3 Max");
    expect(compactGpu("Apple M4 Pro")).toBe("M4 Pro");
  });

  test("preserves meaningful labels when stripping would leave a generic or empty name", () => {
    expect(compactGpu("AMD Radeon(TM) Graphics")).toBe("Radeon Graphics");
    expect(compactGpu("Intel(R) Graphics")).toBe("Intel Graphics");
    expect(compactGpu("Apple GPU")).toBe("Apple GPU");
    expect(compactGpu("NVIDIA")).toBe("NVIDIA");
    expect(compactGpu("   NVIDIA GeForce   RTX 3090  ")).toBe("RTX 3090");
    expect(compactGpu("   ")).toBe("");
  });
});

describe("buildTelemetry", () => {
  test("formats GPU with VRAM, local models and tailnet peers", () => {
    const hardware = hw({
      gpus: [{ name: "NVIDIA GeForce RTX 4090", total: 24e9, free: 20e9 }],
      vram: 24e9,
      vram_free: 20e9,
      backend: "cuda",
    });
    const models = [
      model(AUTO),
      model("qwen3-32b"),
      model("llama-3.3-8b"),
      model("gemma-3-12b@mac", { node: "mac" }),
      model("bge-m3", { embedding: true }),
    ];

    expect(buildTelemetry(hardware, models, 2, EN)).toEqual([
      "RTX 4090 · 24 GB VRAM · CUDA",
      "2 local models",
      "3 tailnet nodes",
    ]);
  });

  test("handles GPU without VRAM and 1 local model singular with 0 peers", () => {
    const hardware = hw({
      gpus: [{ name: "Apple M3 Max", total: 0, free: 0 }],
      backend: "metal",
    });

    expect(buildTelemetry(hardware, [model(AUTO), model("qwen3-8b")], 0, EN)).toEqual([
      "M3 Max · Metal",
      "1 local model",
    ]);
  });

  test("falls back to GPU label when GPU name is blank", () => {
    const hardware = hw({
      gpus: [{ name: "   ", total: 8e9, free: 6e9 }],
      backend: "vulkan",
    });

    expect(buildTelemetry(hardware, [], 0, EN)).toEqual(["GPU · 8.0 GB VRAM · Vulkan"]);
  });

  test("formats CPU-only machines and avoids duplicating CPU backend when cpu name is blank", () => {
    expect(buildTelemetry(hw({ cpu: "AMD Ryzen 9 7950X", cores: 32, backend: "cpu" }), [model("qwen3-4b")], 0, EN)).toEqual([
      "AMD Ryzen 9 7950X · 32 threads · CPU",
      "1 local model",
    ]);

    expect(buildTelemetry(hw({ cpu: "", cores: 8, backend: "cpu" }), [], 0, EN)).toEqual(["CPU · 8 threads"]);
    expect(buildTelemetry(hw({ cpu: "", cores: 0, backend: "cpu" }), [], 0, EN)).toEqual(["CPU"]);
  });

  test("omits models segment for 0 local models and omits peers when peerCount is 0", () => {
    const peerOnly = [model(AUTO), model("qwen3@rig", { node: "rig" }), model("bge-m3", { embedding: true })];
    expect(buildTelemetry(null, peerOnly, 0, EN)).toEqual([]);
    expect(buildTelemetry(null, [], 1, EN)).toEqual(["2 tailnet nodes"]);
  });
});

type BacktickHit = { file: string; line: number; literal: string };

/** Scans every `pick({ ... })` table in TypeScript/TSX source for literal markdown backticks in prose strings. */
function findPickBackticks(source: string, file: string): BacktickHit[] {
  const hits: BacktickHit[] = [];
  const pickRe = /\bpick(?:<[^>]*>)?\s*\(\s*\{/g;
  const lineAt = (offset: number) => source.slice(0, offset).split("\n").length;

  let match: RegExpExecArray | null;
  while ((match = pickRe.exec(source)) !== null) {
    let i = match.index + match[0].length;
    let depth = 1;

    const scanTemplate = () => {
      const start = i - 1;
      let hasEscapedBacktick = false;
      while (i < source.length) {
        const ch = source[i++];
        if (ch === "\\") {
          if (source[i] === "`") hasEscapedBacktick = true;
          i++;
        } else if (ch === "`") {
          if (hasEscapedBacktick) hits.push({ file, line: lineAt(start), literal: source.slice(start, i) });
          return;
        } else if (ch === "$" && source[i] === "{") {
          i++;
          scanBlock(1);
        }
      }
    };

    const scanQuoted = (quote: '"' | "'") => {
      const start = i - 1;
      let hasBacktick = false;
      while (i < source.length) {
        const ch = source[i++];
        if (ch === "\\") {
          if (source[i] === "`") hasBacktick = true;
          i++;
        } else if (ch === quote) {
          if (hasBacktick) hits.push({ file, line: lineAt(start), literal: source.slice(start, i) });
          return;
        } else if (ch === "`") {
          hasBacktick = true;
        }
      }
    };

    const scanBlock = (initialDepth: number) => {
      let local = initialDepth;
      while (i < source.length && local > 0) {
        const ch = source[i++];
        if (ch === "/" && source[i] === "/") {
          while (i < source.length && source[i] !== "\n") i++;
        } else if (ch === "/" && source[i] === "*") {
          i++;
          while (i < source.length && !(source[i] === "*" && source[i + 1] === "/")) i++;
          i += 2;
        } else if (ch === '"' || ch === "'") {
          scanQuoted(ch);
        } else if (ch === "`") {
          scanTemplate();
        } else if (ch === "{") {
          local++;
        } else if (ch === "}") {
          local--;
        }
      }
      return local;
    };

    depth = scanBlock(depth);
    if (depth === 0) pickRe.lastIndex = i;
  }

  return hits;
}

function walkSourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkSourceFiles(full));
    else if (/\.(ts|tsx)$/.test(entry.name) && !entry.name.endsWith(".test.ts")) out.push(full);
  }
  return out;
}

describe("UI string audit (no literal markdown backticks)", () => {
  test("detector catches raw backticks in quoted and template strings while ignoring normal templates", () => {
    const sample = `
      const T = pick({
        en: {
          ok: "Plain prose",
          tpl: (n: number) => \`\${n} items\`,
          alsoOk: "More prose",
          badDouble: "Check that \`lair serve\` is running.",
          badSingle: 'Run \`lair\` now.',
          badTemplate: (cmd: string) => \`Run \\\`\${cmd}\\\`\`,
        },
      });
    `;
    const hits = findPickBackticks(sample, "sample.tsx");
    expect(hits).toHaveLength(3);
    expect(hits.map((h) => h.literal)).toEqual([
      '"Check that `lair serve` is running."',
      "'Run `lair` now.'",
      "`Run \\`${cmd}\\``",
    ]);
  });

  test("App.tsx, Chat.tsx, and all T = pick(...) tables in web/src contain zero literal markdown backticks", () => {
    const srcRoot = import.meta.dir;
    const files = walkSourceFiles(srcRoot);
    const rels = files.map((f) => relative(srcRoot, f));

    expect(rels).toContain("App.tsx");
    expect(rels).toContain("Chat.tsx");

    const violations = files.flatMap((file) => findPickBackticks(readFileSync(file, "utf8"), relative(srcRoot, file)));
    expect(violations).toEqual([]);
  });
});
