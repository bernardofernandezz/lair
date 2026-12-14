// The assistant's answer as speech: Markdown streamed in, short plain sentences out, code left on screen.

/** What of `md` reads aloud: link text without the address, no code, tables, markup or URLs. */
export function speakable(md: string): string {
  return md
    .split("\n")
    .filter((line) => !/^\s*\|/.test(line)) // table rows
    .join(" ")
    .replace(/!\[[^\]]*\]\([^)]*\)/g, "") // images
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1") // links
    .replace(/https?:\/\/\S+/g, "")
    .replace(/`([^`]{1,40})`/g, "$1") // short inline code reads fine
    .replace(/`[^`]*`/g, "")
    .replace(/<[^>]+>/g, "")
    .replace(/(^|\s)(#{1,6}|[-*+]|\d+[.)])\s+/g, "$1") // headings, list markers
    .replace(/[*_~]+/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

/** Characters a sentence may grow to before it is cut at a space: the first audio must not wait long. */
const MAX = 160;

/** Splits streamed answer text into sentences to speak as soon as each is complete. */
export class Chunker {
  private raw = "";
  private text = "";
  private code = false;

  /** Feeds a delta; answers the sentences it completed. */
  push(delta: string): string[] {
    this.raw += delta;
    for (;;) {
      const fence = this.raw.indexOf("```");
      if (fence < 0) {
        // One or two trailing backticks may be the start of a fence.
        const keep = this.raw.match(/`{1,2}$/)?.[0].length ?? 0;
        if (!this.code) this.text += this.raw.slice(0, this.raw.length - keep);
        this.raw = this.raw.slice(this.raw.length - keep);
        break;
      }
      if (!this.code) this.text += this.raw.slice(0, fence) + "\n";
      this.code = !this.code;
      this.raw = this.raw.slice(fence + 3);
    }
    return this.take(false);
  }

  /** The rest, once the answer is complete. */
  flush(): string[] {
    if (!this.code) this.text += this.raw;
    this.raw = "";
    return this.take(true);
  }

  private take(all: boolean): string[] {
    const out: string[] = [];
    for (;;) {
      const m = /[.!?…](?=\s)|\n/.exec(this.text);
      let end = m ? m.index + 1 : -1;
      if (end < 0 && this.text.length > MAX) end = this.text.lastIndexOf(" ", MAX) + 1 || MAX;
      if (end < 0) break;
      const s = speakable(this.text.slice(0, end));
      this.text = this.text.slice(end);
      if (/\p{L}|\p{N}/u.test(s)) out.push(s);
    }
    if (all) {
      const s = speakable(this.text);
      this.text = "";
      if (/\p{L}|\p{N}/u.test(s)) out.push(s);
    }
    return out;
  }
}
