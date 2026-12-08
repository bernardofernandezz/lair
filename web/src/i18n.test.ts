import { afterEach, describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import en from "./locales/en.json";
import { ago, bytes, currentLocale, fmt, install, LOCALES, match, messages, setLocale, type Plural } from "./i18n";

const dir = join(import.meta.dir, "locales");
const catalogs: Record<string, unknown> = Object.fromEntries(
  readdirSync(dir)
    .filter((f) => f.endsWith(".json"))
    .map((f) => [f.slice(0, -5), JSON.parse(readFileSync(join(dir, f), "utf8"))]),
);

const isPlural = (v: unknown): v is Plural => !!v && typeof v === "object" && typeof (v as Plural).other === "string";

/** Every message in a catalog by id (`settings.save`): strings and plural objects. */
function messagesOf(o: unknown, prefix = ""): [string, string | Plural][] {
  return Object.entries(o as Record<string, unknown>).flatMap(([k, v]) =>
    typeof v === "string" || isPlural(v) ? [[prefix + k, v] as [string, string | Plural]] : messagesOf(v, `${prefix}${k}.`),
  );
}

const vars = (m: string | Plural) => new Set((typeof m === "string" ? [m] : Object.values(m)).flatMap((s) => [...s!.matchAll(/\{(\w+)\}/g)].map((x) => x[1])));

afterEach(() => install("en", en));

describe("catalogs", () => {
  const english = new Map(messagesOf(en));

  test("there is one per language the switcher lists, and no other", () => {
    expect(Object.keys(catalogs).sort()).toEqual(Object.keys(LOCALES).sort());
  });

  for (const [lang, catalog] of Object.entries(catalogs)) {
    const own = new Map(messagesOf(catalog));

    test(`${lang} has exactly the English message ids`, () => {
      expect([...own.keys()].sort()).toEqual([...english.keys()].sort());
    });

    test(`${lang} keeps each message's placeholders and its plural forms`, () => {
      const rules = new Intl.PluralRules(lang);
      const all = rules.resolvedOptions().pluralCategories;
      // Every category the language can select, so a count in the millions still has its own form.
      const needed = new Set(all);
      for (const [id, m] of own) {
        const source = english.get(id)!;
        expect({ id, vars: [...vars(m)].sort() }).toEqual({ id, vars: [...vars(source)].sort() });
        if (isPlural(source)) {
          const forms = Object.keys(m as object);
          expect({ id, missing: [...needed].filter((f) => !forms.includes(f)) }).toEqual({ id, missing: [] });
          expect({ id, unknown: forms.filter((f) => !all.includes(f as Intl.LDMLPluralRule)) }).toEqual({ id, unknown: [] });
        }
        else expect({ id, type: typeof m }).toEqual({ id, type: "string" });
      }
    });

    test(`${lang} has no markdown backticks: the UI shows them literally`, () => {
      expect([...own].filter(([, m]) => JSON.stringify(m).includes("`")).map(([id]) => id)).toEqual([]);
    });

    test(`${lang} keeps the spaces messages are joined with`, () => {
      // Several strings concatenate with an element or a following sentence, so their edge spaces are part of the message.
      const edge = (s: string) => [s.match(/^\s*/)![0], s.match(/\s*$/)![0]];
      const edges = (m: string | Plural, shape: string | Plural) =>
        typeof m === "string" || typeof shape === "string"
          ? typeof m === "string" && typeof shape === "string" && edge(m)
          : Object.fromEntries(
              Object.keys(m)
                .filter((form) => form in shape)
                .map((form) => [form, edge(m[form as Intl.LDMLPluralRule]!)]),
            );
      expect([...own].filter(([id, m]) => JSON.stringify(edges(m, english.get(id)!)) !== JSON.stringify(edges(english.get(id)!, m))).map(([id]) => id)).toEqual([]);
    });
  }
});

describe("fmt", () => {
  test("fills placeholders and formats numbers in the current language", () => {
    expect(fmt("{a} of {b}", { a: "1 GB", b: 12345 })).toBe("1 GB of 12,345");
    install("de", {});
    expect(fmt("{b}", { b: 12345 })).toBe("12.345");
  });

  test("picks the plural form Intl.PluralRules names", () => {
    const p = { zero: "z {n}", one: "o {n}", two: "t {n}", few: "f {n}", many: "m {n}", other: "x {n}" };
    expect([1, 2, 5].map((n) => fmt(p, { n }))).toEqual(["o 1", "x 2", "x 5"]);
    install("ru", {});
    expect([1, 3, 5, 21].map((n) => fmt(p, { n }))).toEqual(["o 1", "f 3", "m 5", "o 21"]);
    install("ar", {});
    expect([0, 1, 2, 3, 11, 100].map((n) => fmt(p, { n }))).toEqual(["z 0", "o 1", "t 2", "f 3", "m 11", "x 100"]);
    install("ja", {});
    expect(fmt({ other: "{n} 件" }, { n: 1 })).toBe("1 件");
  });
});

describe("messages", () => {
  test("answer in the installed language and fall back to English per message", () => {
    const T = messages("settings");
    install("fr", { settings: { save: "Enregistrer", requests: "wrong shape", tabs: { general: "Général" } } });
    expect(T.save).toBe("Enregistrer");
    expect(T.tabs.general).toBe("Général");
    expect(T.close).toBe(en.settings.close);
    expect(T.tabs.models).toBe(en.settings.tabs.models);
    expect(T.requests).toEqual(en.settings.requests);
    expect((T.dest as Record<string, string | undefined>).nope).toBeUndefined();
  });

  test("a loaded catalog replaces English", async () => {
    await setLocale("ja");
    expect(messages("settings").language).toBe((catalogs.ja as typeof en).settings.language);
  });

  test("a quicker pick made since wins over a catalog still loading", async () => {
    await Promise.all([setLocale("ar"), setLocale("en")]);
    expect(currentLocale()).toBe("en");
    expect(messages("settings").language).toBe(en.settings.language);
  });
});

test("match picks the first browser language lair speaks, by region then by language", () => {
  expect(match(["pt-PT"])).toBe("pt-BR");
  expect(match(["zh-TW", "en"])).toBe("zh-CN");
  expect(match(["xx", "de-AT"])).toBe("de");
  expect(match(["EN-us"])).toBe("en");
  expect(match([])).toBe("en");
});

test("sizes and times use Intl", () => {
  expect(bytes(3.4e9, "gigabyte")).toBe("3.4 GB");
  expect(bytes(42e9, "gigabyte")).toBe("42 GB");
  expect(ago(12)).toBe("12s ago");
  expect(ago(7200)).toBe("2h ago");
});
