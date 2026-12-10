// Line diffs for the agent's file edits: Myers' algorithm over lines, grouped into unified hunks.

export type Line = { kind: " " | "+" | "-"; text: string; /** 1-based, in the old or new file */ old?: number; new?: number };
/** `oldStart`/`newStart` are 0-based line indexes of the hunk's first line (context included). */
export type Hunk = { oldStart: number; newStart: number; lines: Line[] };

/** Lines as the server splits them: joining with `\n` gives the text back exactly. */
const split = (text: string) => text.split("\n");

/** The shortest edit script from `a` to `b` (Myers, O((N+M)·D)), after trimming what both share at the ends. */
function script(a: string[], b: string[]): Line[] {
  let pre = 0;
  while (pre < a.length && pre < b.length && a[pre] === b[pre]) pre++;
  let post = 0;
  while (post < a.length - pre && post < b.length - pre && a[a.length - 1 - post] === b[b.length - 1 - post]) post++;
  const A = a.slice(pre, a.length - post);
  const B = b.slice(pre, b.length - post);
  const n = A.length;
  const m = B.length;
  const max = n + m;
  const v = new Int32Array(2 * max + 2);
  const trace: Int32Array[] = [];
  outer: for (let d = 0; d <= max; d++) {
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && v[max + k - 1] < v[max + k + 1]) ? v[max + k + 1] : v[max + k - 1] + 1;
      let y = x - k;
      while (x < n && y < m && A[x] === B[y]) x++, y++;
      v[max + k] = x;
      if (x >= n && y >= m) break outer;
    }
  }
  // Walk the trace back from the end to recover the edits.
  const mid: Line[] = [];
  let x = n;
  let y = m;
  for (let d = trace.length - 1; d >= 0 && (x > 0 || y > 0); d--) {
    const tv = trace[d];
    const k = x - y;
    const prevK = k === -d || (k !== d && tv[max + k - 1] < tv[max + k + 1]) ? k + 1 : k - 1;
    const px = tv[max + prevK];
    const py = px - prevK;
    while (x > px && y > py) mid.push({ kind: " ", text: A[--x] }), y--;
    if (d > 0) {
      if (x === px) mid.push({ kind: "+", text: B[--y] });
      else mid.push({ kind: "-", text: A[--x] });
    }
  }
  mid.reverse();
  const same = (s: string[]) => s.map((text): Line => ({ kind: " ", text }));
  const all = [...same(a.slice(0, pre)), ...mid, ...same(a.slice(a.length - post))];
  let o = 0;
  let w = 0;
  for (const l of all) {
    if (l.kind !== "+") l.old = ++o;
    if (l.kind !== "-") l.new = ++w;
  }
  return all;
}

/** `before` → `after` as unified hunks with `context` unchanged lines around each change. Absent files are empty. */
export function diff(before: string | null, after: string | null, context = 3): Hunk[] {
  const lines = script(split(before ?? ""), split(after ?? ""));
  const hunks: Hunk[] = [];
  let i = 0;
  while (i < lines.length) {
    if (lines[i].kind === " ") {
      i++;
      continue;
    }
    const start = Math.max(0, i - context);
    // Take in the next change while it is within two contexts of this one, so hunks never overlap.
    let end = i;
    for (let j = i; j < lines.length; j++) {
      if (lines[j].kind !== " ") end = j;
      else if (j - end > 2 * context) break;
    }
    const stop = Math.min(lines.length, end + context + 1);
    const slice = lines.slice(start, stop);
    const at = (side: "old" | "new") => slice.find((l) => l[side] !== undefined)?.[side];
    // A hunk with no line on one side (a whole file added) starts where the other side's lines would be.
    const oldStart = (at("old") ?? lines.slice(0, start).filter((l) => l.kind !== "+").length + 1) - 1;
    const newStart = (at("new") ?? lines.slice(0, start).filter((l) => l.kind !== "-").length + 1) - 1;
    hunks.push({ oldStart, newStart, lines: slice });
    i = stop;
  }
  return hunks;
}

/** The hunk's lines as the file had them before (context and removed lines), joined like the file. */
export const before = (h: Hunk) => h.lines.filter((l) => l.kind !== "+").map((l) => l.text).join("\n");
/** The hunk's lines as the file has them after (context and added lines). */
export const after = (h: Hunk) => h.lines.filter((l) => l.kind !== "-").map((l) => l.text).join("\n");

/** Lines added and removed over all hunks. */
export function stat(hunks: Hunk[]) {
  let added = 0;
  let removed = 0;
  for (const h of hunks) for (const l of h.lines) l.kind === "+" ? added++ : l.kind === "-" && removed++;
  return { added, removed };
}

/** A file in a unified diff as git writes it (`git diff`): its path and hunks. Binary files have no hunks. */
export type FilePatch = { path: string; hunks: Hunk[] };

/** Reads `git diff` output into files and hunks, counting each hunk's lines so content like `--- x` stays content. */
export function parsePatch(text: string): FilePatch[] {
  const files: FilePatch[] = [];
  const rows = text.split("\n");
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
    if (row.startsWith("diff --git ")) {
      files.push({ path: row.slice(row.lastIndexOf(" b/") + 3), hunks: [] });
      continue;
    }
    const head = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(row);
    const file = files[files.length - 1];
    if (!head || !file) continue;
    let [oldLeft, newLeft] = [Number(head[2] ?? 1), Number(head[4] ?? 1)];
    let [old, nu] = [Number(head[1]), Number(head[3])];
    const hunk: Hunk = { oldStart: Math.max(0, old - 1), newStart: Math.max(0, nu - 1), lines: [] };
    while ((oldLeft > 0 || newLeft > 0) && i + 1 < rows.length) {
      const line = rows[++i];
      if (line.startsWith("\\")) continue; // "\ No newline at end of file"
      const kind = line[0] === "+" || line[0] === "-" ? line[0] : " ";
      const text = line.slice(1);
      if (kind === "+") hunk.lines.push({ kind, text, new: nu++ }), newLeft--;
      else if (kind === "-") hunk.lines.push({ kind, text, old: old++ }), oldLeft--;
      else hunk.lines.push({ kind, text, old: old++, new: nu++ }), oldLeft--, newLeft--;
    }
    file.hunks.push(hunk);
  }
  return files;
}
