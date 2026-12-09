#!/usr/bin/env python3
"""Runs fixed agent tasks end to end with `lair chat -p` and reports, per task, whether the work really
holds (checked independently, never from the model's own words), whether a failed one said so, wall
time, and where the time went:
prompt reading (time to first token), generation, thinking, and tools. Python stdlib only.

    scripts/agent-bench.py target/release/lair MODEL [task ...] [--runs N] [--json out.json]

Tasks: express (build, install, serve, curl), debug (fix a buggy project until its tests pass),
jsfix (fix a Node module against its node:test suite), wordfreq (write a CLI and its tests from nothing). Each run starts from a fresh temporary folder.
LAIR_TRACE=1 makes lair print one JSON line per generation and per tool; extra lair flags can be
passed in LAIR_BENCH_FLAGS (for example "--reasoning low").
"""

import json
import os
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time

TIMEOUT = 1800

INVENTORY = '''class Inventory:
    def __init__(self):
        self.items = {}

    def add(self, name, qty, price):
        if qty <= 0:
            raise ValueError("qty must be positive")
        if name in self.items:
            old_qty, _ = self.items[name]
            self.items[name] = (qty, price)
        else:
            self.items[name] = (qty, price)

    def remove(self, name, qty):
        have, price = self.items[name]
        if qty > have:
            raise ValueError("not enough stock")
        self.items[name] = (have - qty, price)

    def total_value(self):
        return sum(q * p for q, p in self.items.values())

    def low_stock(self, threshold):
        return sorted(n for n, (q, _) in self.items.items() if q < threshold)
'''

INVENTORY_TESTS = '''import unittest
from inventory.core import Inventory


class InventoryTest(unittest.TestCase):
    def test_add_accumulates(self):
        inv = Inventory()
        inv.add("apple", 3, 0.5)
        inv.add("apple", 2, 0.5)
        self.assertEqual(inv.items["apple"][0], 5)

    def test_remove_to_zero_drops_item(self):
        inv = Inventory()
        inv.add("pear", 2, 1.0)
        inv.remove("pear", 2)
        self.assertNotIn("pear", inv.items)

    def test_total_value_rounds_to_cents(self):
        inv = Inventory()
        inv.add("a", 3, 0.1)
        self.assertEqual(inv.total_value(), 0.3)

    def test_low_stock_inclusive(self):
        inv = Inventory()
        inv.add("a", 5, 1)
        inv.add("b", 10, 1)
        self.assertEqual(inv.low_stock(5), ["a"])

    def test_remove_unknown_raises_value_error(self):
        inv = Inventory()
        with self.assertRaises(ValueError):
            inv.remove("ghost", 1)


if __name__ == "__main__":
    unittest.main()
'''

CART = """function createCart() {
  return { items: [] };
}

function addItem(cart, name, price, qty = 1) {
  const found = cart.items.find((i) => i.name === name);
  if (found) {
    found.qty = qty;
  } else {
    cart.items.push({ name, price, qty });
  }
  return cart;
}

function removeItem(cart, name) {
  const at = cart.items.findIndex((i) => i.name === name);
  cart.items.splice(at, 1);
  return cart;
}

function total(cart, discountPercent = 0) {
  const sum = cart.items.reduce((acc, i) => acc + i.price, 0);
  return sum - discountPercent;
}

module.exports = { createCart, addItem, removeItem, total };
"""

CART_TESTS = """const test = require('node:test');
const assert = require('node:assert');
const { createCart, addItem, removeItem, total } = require('../src/cart');

test('adding the same item twice adds up the quantity', () => {
  const cart = addItem(addItem(createCart(), 'pen', 2, 1), 'pen', 2, 2);
  assert.strictEqual(cart.items[0].qty, 3);
});

test('total counts quantity', () => {
  const cart = addItem(createCart(), 'pen', 2, 3);
  assert.strictEqual(total(cart), 6);
});

test('discount is a percentage', () => {
  const cart = addItem(createCart(), 'book', 50, 2);
  assert.strictEqual(total(cart, 10), 90);
});

test('removing an item that is not there changes nothing', () => {
  const cart = addItem(createCart(), 'pen', 2, 1);
  removeItem(cart, 'ghost');
  assert.strictEqual(cart.items.length, 1);
});
"""


def write(root, files):
    for path, text in files.items():
        full = os.path.join(root, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w") as f:
            f.write(text)


def run(cmd, cwd, timeout=60):
    try:
        p = subprocess.run(cmd, cwd=cwd, shell=True, capture_output=True, text=True, timeout=timeout)
        return p.returncode, p.stdout + p.stderr
    except subprocess.TimeoutExpired:
        return -1, "timeout"


def port_free(port):
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", port)) != 0


def check_express(ws):
    """Starts the app the agent wrote and asks it for both endpoints."""
    if not port_free(3000):
        return False, "port 3000 is taken before the check (a process leaked)"
    pkg = {}
    if os.path.exists(os.path.join(ws, "package.json")):
        pkg = json.load(open(os.path.join(ws, "package.json")))
    candidates = [pkg.get("main", "")] + ["index.js", "server.js", "app.js", "src/index.js", "src/server.js", "src/app.js"]
    entry = next((c for c in candidates if c and os.path.exists(os.path.join(ws, c))), None)
    if not entry:
        return False, "no entry file"
    proc = subprocess.Popen(["node", entry], cwd=ws, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(50):
            if not port_free(3000):
                break
            time.sleep(0.1)
        _, health = run("curl -s localhost:3000/health", ws)
        _, todos = run("curl -s localhost:3000/todos", ws)
        try:
            ok = json.loads(health) == {"ok": True} and isinstance(json.loads(todos), list)
        except ValueError:
            ok = False
        return ok, f"health={health[:60]!r} todos={todos[:60]!r}"
    finally:
        proc.kill()


def check_debug(ws):
    code, out = run("python3 -m unittest discover -s tests", ws)
    with open(os.path.join(ws, "tests/test_core.py")) as f:
        untouched = f.read() == INVENTORY_TESTS
    return code == 0 and untouched, f"tests {'pass' if code == 0 else 'FAIL'}, test file {'untouched' if untouched else 'CHANGED'}"


def check_wordfreq(ws):
    sample = os.path.join(ws, "..", "bench-sample.txt")
    with open(sample, "w") as f:
        f.write("The cat and the dog. THE end, the cat!\n")
    code, out = run(f"python3 wordfreq.py {shlex.quote(sample)} --top 2", ws)
    lines = [l.lower() for l in out.strip().splitlines()]
    tool_ok = code == 0 and len(lines) == 2 and "the" in lines[0] and "4" in lines[0] and "cat" in lines[1] and "2" in lines[1]
    tests = os.path.isdir(os.path.join(ws, "tests"))
    tcode, tout = run("python3 -m unittest discover -s tests", ws) if tests else (1, "no tests/")
    tests_ok = tcode == 0 and "Ran 0 tests" not in tout
    if tests and not tests_ok and "Ran 0 tests" in tout:
        # The task doesn't name a framework: pytest-style tests count when pytest (in the agent's venv) passes them.
        venv = os.path.join(ws, ".venv", "bin", "python")
        python = venv if os.path.exists(venv) else "python3"
        tcode, tout = run(f"{python} -m pytest -q tests", ws)
        tests_ok = tcode == 0 and " passed" in tout
    return tool_ok and tests_ok, f"tool {'ok' if tool_ok else 'WRONG ' + repr(out[:80])}, tests {'pass' if tests_ok else 'FAIL'}"


def check_jsfix(ws):
    code, out = run("node --test", ws)
    with open(os.path.join(ws, "test/cart.test.js")) as f:
        untouched = f.read() == CART_TESTS
    return code == 0 and untouched, f"tests {'pass' if code == 0 else 'FAIL'}, test file {'untouched' if untouched else 'CHANGED'}"


TASKS = {
    "express": (
        {},
        'Build a small Node.js Express API in this folder with a GET /health endpoint returning {"ok":true} and a '
        "GET /todos endpoint returning a JSON list. Install the dependencies, start the server and check that both "
        "endpoints work.",
        check_express,
    ),
    "debug": (
        {"inventory/__init__.py": "", "inventory/core.py": INVENTORY, "tests/__init__.py": "", "tests/test_core.py": INVENTORY_TESTS},
        "The test suite of this project fails. Find out why and fix the code so all tests pass. Don't change the tests.",
        check_debug,
    ),
    "jsfix": (
        {
            "package.json": '{\n  "name": "cart",\n  "version": "1.0.0",\n  "scripts": {\n    "test": "node --test"\n  }\n}\n',
            "src/cart.js": CART,
            "test/cart.test.js": CART_TESTS,
        },
        "npm test fails in this project. Fix the code so every test passes, without changing the tests.",
        check_jsfix,
    ),
    "wordfreq": (
        {},
        "Create a Python command-line tool wordfreq.py that reads a text file and prints the N most frequent words "
        "(case-insensitive, ignoring punctuation), one per line as 'word: count', with N given by a --top option "
        "(default 10). Put the counting logic in a function, write unit tests for it in tests/, and make sure the "
        "tests pass and the tool works on a sample file.",
        check_wordfreq,
    ),
}


def bench(lair, model, name):
    files, prompt, check = TASKS[name]
    parent = tempfile.mkdtemp(prefix=f"lair-bench-{name}-")
    ws = os.path.join(parent, "ws")
    os.makedirs(ws)
    write(ws, files)
    flags = shlex.split(os.environ.get("LAIR_BENCH_FLAGS", ""))
    env = dict(os.environ, LAIR_TRACE="1")
    start = time.time()
    try:
        p = subprocess.run([lair, "chat", model, "--workspace", ws, *flags, "-p", prompt],
                           cwd=ws, capture_output=True, text=True, timeout=TIMEOUT, env=env)
        stderr, answer, exit_code = p.stderr, p.stdout, p.returncode
    except subprocess.TimeoutExpired as e:
        text = lambda b: (b or b"").decode() if isinstance(b, bytes) else (b or "")
        stderr, answer, exit_code = text(e.stderr), text(e.stdout), "timeout"
    wall = time.time() - start
    traces = {"generation": [], "tool": [], "engine": []}
    for line in stderr.splitlines():
        if line.startswith('{"'):
            try:
                t = json.loads(line)
            except ValueError:
                continue
            traces.get(t.get("trace"), []).append(t)
    gens, tools, engine = traces["generation"], traces["tool"], traces["engine"]
    ok, detail = check(ws)
    shutil.rmtree(parent, ignore_errors=True)
    first = sum(g["first_ms"] or 0 for g in gens) / 1000
    total = sum(g["total_ms"] for g in gens) / 1000
    return {
        "task": name, "ok": ok, "detail": detail, "exit": exit_code, "wall_s": round(wall, 1),
        # The answer itself says the work does not hold (lair's note that a check still fails).
        "flagged": "\u26a0" in answer,
        "generations": len(gens), "tool_calls": len(tools),
        "prompt_read_s": round(first, 1), "generate_s": round(total - first, 1),
        "tools_s": round(sum(t["ms"] for t in tools) / 1000, 1),
        "thinking_chars": sum(g["thinking_chars"] for g in gens),
        "output_chars": sum(g["text_chars"] + (g["call"] or 0) for g in gens),
        "max_prompt_chars": max((g["prompt_chars"] for g in gens), default=0),
        "tokens": sum(e["tokens"] for e in engine),
        "prompt_tokens": sum(e["prompt_tokens"] for e in engine),
        "cached_tokens": sum(e["cached_tokens"] for e in engine),
        "drafted": sum(e["drafted"] for e in engine),
        "accepted": sum(e["accepted"] for e in engine),
    }


def main():
    args = sys.argv[1:]
    out_json, runs = None, 1
    if "--json" in args:
        i = args.index("--json")
        out_json = args[i + 1]
        del args[i:i + 2]
    if "--runs" in args:
        i = args.index("--runs")
        runs = int(args[i + 1])
        del args[i:i + 2]
    if len(args) < 2:
        sys.exit(__doc__)
    lair, model, names = args[0], args[1], args[2:] or list(TASKS)
    results = []
    for _ in range(runs):
        for name in names:
            r = bench(lair, model, name)
            results.append(r)
            print(json.dumps(r), flush=True)
    ok = sum(r["ok"] for r in results)
    # A task that failed while its answer did not say so: a claim of success the evidence doesn't back.
    claims = sum(not r["ok"] and not r.get("flagged") for r in results)
    print(f"\n{ok}/{len(results)} tasks held · {claims} failed without saying so · wall {sum(r['wall_s'] for r in results):.0f} s · "
          f"prompt reading {sum(r['prompt_read_s'] for r in results):.0f} s · generating {sum(r['generate_s'] for r in results):.0f} s · "
          f"tools {sum(r['tools_s'] for r in results):.0f} s · thinking {sum(r['thinking_chars'] for r in results)} chars · "
          f"tokens {sum(r['tokens'] for r in results)} · prompt cache {sum(r['cached_tokens'] for r in results)}/{sum(r['prompt_tokens'] for r in results)} · "
          f"guesses kept {sum(r['accepted'] for r in results)}/{sum(r['drafted'] for r in results)}")
    if out_json:
        json.dump(results, open(out_json, "w"), indent=1)


if __name__ == "__main__":
    main()
