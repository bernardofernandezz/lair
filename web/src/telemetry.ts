import { AUTO, type Hardware, type ModelInfo } from "./api";
import { gb } from "./models";

export type TelemetryLabels = {
  backend: Record<Hardware["backend"], string>;
  threads: (n: number) => string;
  localModels: (n: number) => string;
  nodes: (n: number) => string;
};

const GENERIC_GPU = /^(graphics|gpu)$/i;

/** Short, readable GPU label for the telemetry strip: drops noisy vendor prefixes and trademark markers. */
export function compactGpu(name: string): string {
  const cleaned = name
    .replace(/\((?:R|TM)\)|[®™]/gi, "")
    .replace(/\s+/g, " ")
    .trim();
  if (!cleaned) return "";

  const candidates = [
    cleaned.replace(/^(?:NVIDIA GeForce|AMD Radeon)\s+/i, ""),
    cleaned.replace(/^(?:NVIDIA|AMD|Intel|Apple)\s+/i, ""),
  ];
  for (const next of candidates) {
    const trimmed = next.trim();
    if (trimmed && trimmed !== cleaned && !GENERIC_GPU.test(trimmed)) return trimmed;
  }
  return cleaned;
}

/** Formats the empty-workspace telemetry segments: hardware summary, local model count, and tailnet nodes. */
export function buildTelemetry(
  hardware: Hardware | null,
  models: ModelInfo[],
  peerCount: number,
  labels: TelemetryLabels,
): string[] {
  const segments: string[] = [];

  if (hardware) {
    const backend = labels.backend[hardware.backend] ?? hardware.backend;
    if (hardware.gpus.length > 0) {
      const gpu = hardware.gpus[0];
      const parts = [compactGpu(gpu.name) || "GPU"];
      if (gpu.total > 0) parts.push(`${gb(gpu.total)} VRAM`);
      if (backend && parts[0].toUpperCase() !== backend.toUpperCase()) parts.push(backend);
      segments.push(parts.join(" · "));
    } else {
      const cpu = hardware.cpu.replace(/\s+/g, " ").trim();
      const parts: string[] = [];
      if (cpu) parts.push(cpu);
      else if (backend) parts.push(backend);
      if (hardware.cores > 0) parts.push(labels.threads(hardware.cores));
      if (backend && parts[0]?.toUpperCase() !== backend.toUpperCase()) parts.push(backend);
      if (parts.length > 0) segments.push(parts.join(" · "));
    }
  }

  const localModelCount = models.filter((m) => m.id !== AUTO && !m.node && !m.embedding && !m.speech).length;
  if (localModelCount > 0) segments.push(labels.localModels(localModelCount));

  if (peerCount > 0) segments.push(labels.nodes(peerCount + 1));

  return segments;
}
