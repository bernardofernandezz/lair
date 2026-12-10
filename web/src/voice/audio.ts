// Microphone samples on their way to the speech model: resampled to 16 kHz, and cut into utterances by
// loudness. Pure functions and one small class, so they run under `bun test` without a browser.

/** The rate every speech projector in llama.cpp takes. */
export const RATE = 16000;

/** `input` at `from` Hz as `to` Hz, averaging each window: enough of a low-pass for speech going down. */
export function downsample(input: Float32Array, from: number, to = RATE): Float32Array {
  if (from === to) return input.slice();
  const ratio = from / to;
  const out = new Float32Array(Math.floor(input.length / ratio));
  for (let i = 0; i < out.length; i++) {
    const a = Math.floor(i * ratio);
    const b = Math.min(input.length, Math.max(a + 1, Math.floor((i + 1) * ratio)));
    let sum = 0;
    for (let j = a; j < b; j++) sum += input[j];
    out[i] = sum / (b - a);
  }
  return out;
}

/** Loudness of a buffer, 0 for silence. */
export function rms(buf: Float32Array): number {
  let sum = 0;
  for (const s of buf) sum += s * s;
  return buf.length ? Math.sqrt(sum / buf.length) : 0;
}

/** Samples joined into one buffer. */
export function concat(parts: Float32Array[]): Float32Array {
  const out = new Float32Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) out.set(p, (at += p.length) - p.length);
  return out;
}

const FRAME = 320; // 20 ms
const ms = (n: number) => Math.round((n / 1000) * (RATE / FRAME));

/**
 * Finds where speech starts and ends in a 16 kHz stream by loudness against a slowly learned noise floor.
 * An utterance keeps 300 ms from before the onset, so the first word isn't cut, and ends after 700 ms of
 * quiet. `boost` raises the bar while lair is speaking, so its own voice leaking past echo cancellation
 * doesn't count as the user interrupting.
 */
export class Endpointer {
  boost = 1;
  private floor = 0.004;
  private rest = new Float32Array(0);
  private pre: Float32Array[] = [];
  private speech: Float32Array[] | null = null;
  private loud = 0;
  private quiet = 0;
  private voiced = 0;

  /** Feeds samples; `onset` is true when speech just started, `utterance` is set when one just ended. */
  push(samples: Float32Array): { onset: boolean; utterance: Float32Array | null } {
    const all = concat([this.rest, samples]);
    let onset = false;
    let utterance: Float32Array | null = null;
    let i = 0;
    for (; i + FRAME <= all.length; i += FRAME) {
      const frame = all.subarray(i, i + FRAME).slice();
      const level = rms(frame);
      const loud = level > Math.max(0.012, this.floor * 3) * this.boost;
      if (this.speech) {
        this.speech.push(frame);
        this.quiet = loud ? 0 : this.quiet + 1;
        if (loud) this.voiced++;
        if (this.quiet >= ms(700) || this.speech.length >= ms(30000)) {
          // Too little loud sound to be words: a cough, a click.
          if (this.voiced >= ms(200)) utterance = concat(this.speech);
          this.speech = null;
          this.quiet = 0;
        }
        continue;
      }
      this.floor = this.floor * 0.95 + Math.min(level, 0.05) * 0.05;
      this.pre.push(frame);
      if (this.pre.length > ms(300)) this.pre.shift();
      this.loud = loud ? this.loud + 1 : 0;
      if (this.loud >= 3) {
        this.speech = this.pre;
        this.pre = [];
        this.voiced = this.loud;
        this.loud = 0;
        onset = true;
      }
    }
    this.rest = all.slice(i);
    return { onset, utterance };
  }

  /** Drops whatever was being heard, as when lair starts listening again. */
  reset() {
    this.speech = null;
    this.pre = [];
    this.loud = this.quiet = 0;
  }
}

/** Samples as the little-endian float bytes `/lair/v1/audio/transcriptions` takes as `audio/pcm`. */
export function pcmBytes(samples: Float32Array): ArrayBuffer {
  const out = new DataView(new ArrayBuffer(samples.length * 4));
  samples.forEach((s, i) => out.setFloat32(i * 4, s, true));
  return out.buffer;
}
