// The microphone in the app's webview (WKWebView, WebView2, or Chromium's --app window), as 16 kHz mono
// float samples. Echo cancellation keeps lair's own voice out while it speaks. Nothing is recorded to disk.

import { downsample } from "./audio";

/** Why the microphone can't be used: no secure context, the user or OS said no, or there is none. */
export class MicError extends Error {
  constructor(readonly reason: "insecure" | "denied" | "missing" | "failed") {
    super(reason);
  }
}

// Mixes the input down to mono and hands it over 4096 samples at a time (85 ms at 48 kHz).
const TAP = `class Tap extends AudioWorkletProcessor {
  constructor() { super(); this.buf = new Float32Array(4096); this.n = 0; }
  process(inputs) {
    const chans = inputs[0];
    if (chans && chans.length) {
      for (let i = 0; i < chans[0].length; i++) {
        let s = 0;
        for (const c of chans) s += c[i];
        this.buf[this.n++] = s / chans.length;
        if (this.n === this.buf.length) { this.port.postMessage(this.buf); this.buf = new Float32Array(4096); this.n = 0; }
      }
    }
    return true;
  }
}
registerProcessor("lair-tap", Tap);`;

export class Mic {
  private constructor(
    private stream: MediaStream,
    private ctx: AudioContext,
  ) {}

  /** Starts listening; `onSamples` gets 16 kHz mono floats until `close`. */
  static async open(onSamples: (samples: Float32Array) => void): Promise<Mic> {
    // getUserMedia exists only on secure pages: localhost, or HTTPS (`tailscale serve --https` on a tailnet).
    if (!window.isSecureContext || !navigator.mediaDevices?.getUserMedia) throw new MicError("insecure");
    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 } });
    } catch (e) {
      const name = (e as DOMException).name;
      throw new MicError(name === "NotAllowedError" || name === "SecurityError" ? "denied" : name === "NotFoundError" ? "missing" : "failed");
    }
    const ctx = new AudioContext();
    try {
      const url = URL.createObjectURL(new Blob([TAP], { type: "text/javascript" }));
      await ctx.audioWorklet.addModule(url);
      URL.revokeObjectURL(url);
      const tap = new AudioWorkletNode(ctx, "lair-tap");
      tap.port.onmessage = (e) => onSamples(downsample(e.data as Float32Array, ctx.sampleRate));
      ctx.createMediaStreamSource(stream).connect(tap);
      // A node nobody listens to may not run; a silent gain keeps it pulled.
      const mute = ctx.createGain();
      mute.gain.value = 0;
      tap.connect(mute).connect(ctx.destination);
    } catch {
      stream.getTracks().forEach((t) => t.stop());
      void ctx.close();
      throw new MicError("failed");
    }
    return new Mic(stream, ctx);
  }

  close() {
    this.stream.getTracks().forEach((t) => t.stop());
    void this.ctx.close();
  }
}
