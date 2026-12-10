import { describe, expect, test } from "bun:test";
import { after, before, diff, parsePatch, stat } from "./diff";

const render = (a: string | null, b: string | null, c = 1) =>
  diff(a, b, c).map((h) => `@${h.oldStart},${h.newStart}\n` + h.lines.map((l) => l.kind + l.text).join("\n"));

describe("diff", () => {
  test("one change keeps its context and line numbers", () => {
    expect(render("a\nb\nc\nd\n", "a\nB\nc\nd\n")).toEqual(["@0,0\n a\n-b\n+B\n c"]);
    const [h] = diff("a\nb\nc\nd\n", "a\nB\nc\nd\n", 1);
    expect(h.lines.map((l) => [l.old, l.new])).toEqual([[1, 1], [2, undefined], [undefined, 2], [3, 3]]);
  });

  test("far apart changes are separate hunks, near ones merge", () => {
    const old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    expect(render(old, old.replace("2", "two").replace("8", "eight"))).toHaveLength(2);
    expect(render(old, old.replace("2", "two").replace("4", "four"))).toHaveLength(1);
  });

  test("new, emptied and unchanged files", () => {
    expect(render(null, "x\ny\n")).toEqual(["@0,0\n+x\n+y\n "]);
    expect(render("x\n", "")).toEqual(["@0,0\n-x\n "]);
    expect(diff("same\n", "same\n")).toEqual([]);
  });

  test("a hunk's two sides are the text the server swaps back", () => {
    const old = "keep\nold line\nkeep too\n";
    const now = "keep\nnew line\nextra\nkeep too\n";
    const [h] = diff(old, now);
    expect(old).toContain(before(h));
    expect(now).toContain(after(h));
    expect(now.replace(after(h), before(h))).toBe(old);
    expect(stat([h])).toEqual({ added: 2, removed: 1 });
  });

  test("big files with scattered edits stay correct", () => {
    const a = Array.from({ length: 3000 }, (_, i) => `line ${i}`);
    const b = a.map((l, i) => (i % 300 === 0 ? `${l} changed` : l));
    const hunks = diff(a.join("\n"), b.join("\n"));
    expect(hunks).toHaveLength(10);
    expect(stat(hunks)).toEqual({ added: 10, removed: 10 });
  });

  test("a rewrite of a big file is one valid hunk, found without comparing every pair of lines", () => {
    const text = (word: string) => Array.from({ length: 10000 }, (_, i) => `${word} ${i}`).join("\n");
    const [a, b] = [`same\n${text("old")}`, `same\n${text("new")}`];
    const [h, ...rest] = diff(a, b);
    expect(rest).toEqual([]);
    expect([before(h) === a, after(h) === b]).toEqual([true, true]);
    expect(stat([h])).toEqual({ added: 10000, removed: 10000 });
  });
});

describe("parsePatch", () => {
  test("reads each file of a git diff, new files, line numbers and content that looks like a header", () => {
    const patch = [
      "diff --git a/src/a.txt b/src/a.txt",
      "index 1..2 100644",
      "--- a/src/a.txt",
      "+++ b/src/a.txt",
      "@@ -2,3 +2,3 @@ fn x()",
      " keep",
      "--- old dashes",
      "+new",
      " end",
      "\\ No newline at end of file",
      "diff --git a/new.txt b/new.txt",
      "new file mode 100644",
      "--- /dev/null",
      "+++ b/new.txt",
      "@@ -0,0 +1 @@",
      "+hello",
      "diff --git a/logo.png b/logo.png",
      "Binary files differ",
      "",
    ].join("\n");
    const files = parsePatch(patch);
    expect(files.map((f) => f.path)).toEqual(["src/a.txt", "new.txt", "logo.png"]);
    const [h] = files[0].hunks;
    expect([h.oldStart, h.newStart]).toEqual([1, 1]);
    expect(h.lines).toEqual([
      { kind: " ", text: "keep", old: 2, new: 2 },
      { kind: "-", text: "-- old dashes", old: 3 },
      { kind: "+", text: "new", new: 3 },
      { kind: " ", text: "end", old: 4, new: 4 },
    ]);
    expect(files[1].hunks[0]).toEqual({ oldStart: 0, newStart: 0, lines: [{ kind: "+", text: "hello", new: 1 }] });
    expect(stat(files[1].hunks)).toEqual({ added: 1, removed: 0 });
    expect(files[2].hunks).toEqual([]);
    expect(parsePatch("")).toEqual([]);
  });
});
