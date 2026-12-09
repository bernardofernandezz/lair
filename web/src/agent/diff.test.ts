import { describe, expect, test } from "bun:test";
import { after, before, diff, stat } from "./diff";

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
});
