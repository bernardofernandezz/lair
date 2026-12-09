import { describe, expect, test } from "bun:test";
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
