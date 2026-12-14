// Line diffs for the agent's file edits: Myers' algorithm over lines, grouped into unified hunks.

export type Line = { kind: " " | "+" | "-"; text: string; /** 1-based, in the old or new file */ old?: number; new?: number };
/** `oldStart`/`newStart` are 0-based line indexes of the hunk's first line (context included). */
export type Hunk = { oldStart: number; newStart: number; lines: Line[] };

/** Lines as the server splits them: joining with `\n` gives the text back exactly. */
const split = (text: string) => text.split("\n");

/** Edits past which a diff stops looking for what stayed: time and memory grow with their square, and a
 *  rewrite that large reads no better with a few common lines found in it. */
const MAX_EDITS = 2000;

/** The shortest edit script from `A` to `B` (Myers, O((N+M)·D)); null past MAX_EDITS. */
function shortest(A: string[], B: string[]): Line[] | null {
  const n = A.length;
  const m = B.length;
  const max = Math.min(n + m, MAX_EDITS);
  const v = new Int32Array(2 * max + 3);
  // Each step's vector as it was before the step: only the diagonals it can read, `k` at `k + d + 1`.
  const trace: Int32Array[] = [];
  let found = false;
  outer: for (let d = 0; d <= max; d++) {
    trace.push(v.slice(max - d, max + d + 3));
    for (let k = -d; k <= d; k += 2) {
      const i = max + 1 + k;
      let x = k === -d || (k !== d && v[i - 1] < v[i + 1]) ? v[i + 1] : v[i - 1] + 1;
      let y = x - k;
      while (x < n && y < m && A[x] === B[y]) x++, y++;
      v[i] = x;
      if (x >= n && y >= m) {
        found = true;
        break outer;
      }
    }
  }
  if (!found) return null;
  // Walk the trace back from the end to recover the edits.
  const out: Line[] = [];
  let x = n;
  let y = m;
  for (let d = trace.length - 1; d >= 0 && (x > 0 || y > 0); d--) {
    const at = (k: number) => trace[d][k + d + 1];
    const k = x - y;
    const prevK = k === -d || (k !== d && at(k - 1) < at(k + 1)) ? k + 1 : k - 1;
    const px = at(prevK);
    const py = px - prevK;
    while (x > px && y > py) out.push({ kind: " ", text: A[--x] }), y--;
    if (d > 0) {
      if (x === px) out.push({ kind: "+", text: B[--y] });
      else out.push({ kind: "-", text: A[--x] });
    }
  }
  return out.reverse();
}

/** The edit script from `a` to `b`, after trimming what both share at the ends. */
function script(a: string[], b: string[]): Line[] {
  let pre = 0;
  while (pre < a.length && pre < b.length && a[pre] === b[pre]) pre++;
  let post = 0;
  while (post < a.length - pre && post < b.length - pre && a[a.length - 1 - post] === b[b.length - 1 - post]) post++;
  const A = a.slice(pre, a.length - post);
  const B = b.slice(pre, b.length - post);
  const as = (kind: Line["kind"], s: string[]) => s.map((text): Line => ({ kind, text }));
  // With one side empty there is nothing in common to look for.
  const mid = (A.length && B.length && shortest(A, B)) || [...as("-", A), ...as("+", B)];
  const all = [...as(" ", a.slice(0, pre)), ...mid, ...as(" ", a.slice(a.length - post))];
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
