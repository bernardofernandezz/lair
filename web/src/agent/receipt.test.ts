import { describe, expect, test } from "bun:test";
import type { Receipt } from "../api";
import { lastLine, totals, usd } from "./ReceiptCard";

const receipt = (r: Partial<Receipt>): Receipt => ({
  verdict: "unverified",
  why: "no check ran",
  files: [],
  checks: [],
  lsp: [],
  servers: [],
  unrun: [],
  models: [],
  cost_usd: null,
  claims: [],
  ...r,
});

describe("receipt card", () => {
  test("totals add up the files' lines and name the checks and the cost", () => {
    const r = receipt({
      files: [
        { path: "a.py", added: 3, removed: 1, created: false, deleted: false },
        { path: "b.py", added: 2, removed: 0, created: true, deleted: false },
      ],
      checks: [{ command: "pytest", passed: false, exit_code: 1, tail: "1 failed", after: "a.py", by_lair: true }],
      cost_usd: 0.0031,
    });
    expect(totals(r)).toEqual(["Files: 2 +5 −1", "Checks: 1", "$0.0031"]);
    expect(totals(receipt({}))).toEqual([]);
  });

  test("a cost under a cent keeps its digits, the last output line is the failure", () => {
    expect([usd(0.42), usd(0.004)]).toEqual(["$0.42", "$0.0040"]);
    expect(lastLine("…\nE   assert 3 == 4\nFAILED test_a.py\n\n")).toBe("FAILED test_a.py");
    expect(lastLine("")).toBe("");
  });
});
