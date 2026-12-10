// lair's voice: PCM chunks from the speech model played back to back without gaps, or the system's
// local voices when there is no model (or it would be slower than speaking). Network voices are never
// used: they send the text off the machine.

export class Player {
  private ctx: AudioContext | null = null;
  private analyser: AnalyserNode | null = null;
  private at = 0;
  private live = new Set<AudioBufferSourceNode>();
  private level = new Float32Array(256);

  /** Called when the last queued sound has played. */
  onIdle: () => void = () => {};

  private context(): AudioContext {
    if (!this.ctx) {
      this.ctx = new AudioContext();
      this.analyser = this.ctx.createAnalyser();
      this.analyser.connect(this.ctx.destination);
    }
    return this.ctx;
  }

  /** Queues mono float samples at `rate` right after what is already queued. */
  play(samples: Float32Array<ArrayBuffer>, rate: number) {
    const ctx = this.context();
    if (ctx.state === "suspended") void ctx.resume();
    const buf = ctx.createBuffer(1, samples.length, rate);
    buf.copyToChannel(samples, 0);
    const src = ctx.createBufferSource();
    src.buffer = buf;
    src.connect(this.analyser!);
    this.at = Math.max(this.at, ctx.currentTime + 0.05);
    src.start(this.at);
    this.at += buf.duration;
    this.live.add(src);
    src.onended = () => {
      this.live.delete(src);
      if (!this.live.size && !speechSynthesis.speaking) this.onIdle();
    };
  }

  /** Speaks `text` with a voice of the system's for `lang` that runs on this machine; false when there is none. */
  sayLocal(text: string, lang: string): Promise<boolean> {
    const base = lang.split("-")[0];
    const voices = speechSynthesis.getVoices().filter((v) => v.localService);
    const voice = voices.find((v) => v.lang === lang) ?? voices.find((v) => v.lang.split("-")[0] === base);
    if (!voice) return Promise.resolve(false);
    return new Promise((done) => {
      const u = new SpeechSynthesisUtterance(text);
      u.voice = voice;
      u.lang = voice.lang;
      u.onend = u.onerror = () => {
        done(true);
        if (!this.live.size && !speechSynthesis.pending) this.onIdle();
      };
      speechSynthesis.speak(u);
    });
  }

  get playing(): boolean {
    return this.live.size > 0 || speechSynthesis.speaking;
  }

  /** How loud the playback is right now, 0 to about 1, for the orb. */
  loudness(): number {
    if (!this.analyser || !this.live.size) return speechSynthesis.speaking ? 0.4 : 0;
    this.analyser.getFloatTimeDomainData(this.level);
    let sum = 0;
    for (const s of this.level) sum += s * s;
    return Math.min(1, Math.sqrt(sum / this.level.length) * 4);
  }

  /** Silences everything queued, at once. */
  stop() {
    for (const src of this.live) src.stop();
    this.live.clear();
    this.at = 0;
    speechSynthesis.cancel();
  }
}

/** What the speech model answers, or null when it can't speak and `fallback` lets the system's voice say
 *  the sentence instead: a machine short of memory shouldn't leave voice mode silent. */
export async function orLocal<T>(speech: Promise<T>, fallback: boolean, stop: AbortSignal): Promise<T | null> {
  try {
    return await speech;
  } catch (e) {
    if (!fallback || stop.aborted) throw e;
    return null;
  }
}

/** Mono float samples from a stream of little-endian bytes that may split a sample between reads. */
export async function* samples(body: ReadableStream<Uint8Array>): AsyncGenerator<Float32Array<ArrayBuffer>> {
  const reader = body.getReader();
  let carry = new Uint8Array(0);
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return;
    const all = new Uint8Array(carry.length + value.length);
    all.set(carry);
    all.set(value, carry.length);
    const whole = all.length - (all.length % 4);
    carry = all.slice(whole);
    if (whole) yield new Float32Array(all.slice(0, whole).buffer);
  }
}
