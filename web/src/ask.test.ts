import { expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Question } from "./ask";

test("nothing uses the browser's own dialogs: the macOS app window has none and answers Cancel", () => {
  const files = readdirSync(import.meta.dir, { recursive: true, encoding: "utf8" }).filter((f) => /\.tsx?$/.test(f) && !/\.test\./.test(f));
  expect(files.length).toBeGreaterThan(20);
  const bare = files.filter((f) => /(?<![\w.])(?:window\.)?(?:confirm|alert|prompt)\((?!\))/.test(readFileSync(join(import.meta.dir, f), "utf8")));
  expect(bare).toEqual([]);
});

test("a question offers to cancel first and names what the other button does", () => {
  const html = renderToStaticMarkup(createElement(Question, { question: "Delete qwen?", action: "Delete", done: () => {} }));
  expect(html).toContain("Delete qwen?</p>");
  expect(html.indexOf(">Cancel</button>")).toBeLessThan(html.indexOf('value="yes">Delete</button>'));
});
