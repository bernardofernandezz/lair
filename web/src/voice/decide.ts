// Spoken answers to an approval. Misheard words must never authorize a destructive tool on their own:
// anything unclear is no decision, and "always" for a risky tool is left to a click.

export type Decision = "yes" | "no" | "always";

const YES = ["yes", "yeah", "yep", "sure", "ok", "okay", "allow", "approve", "approved", "go ahead", "do it", "run it",
  "sim", "pode", "claro", "manda", "aprovado", "si", "oui", "ja", "da", "evet", "ya", "haan"];
const NO = ["no", "nope", "dont", "stop", "cancel", "deny", "nao", "nein", "non", "net", "hayir", "tidak", "nahin"];
const ALWAYS = ["always", "sempre", "siempre", "toujours", "immer", "vsegda", "selalu", "her zaman", "hamesha"];
// Scripts without spaces between words are matched inside the text.
const YES_CJK = ["はい", "네", "예", "是", "好", "हाँ", "हां", "نعم", "да"];
const NO_CJK = ["いいえ", "아니", "不", "नहीं", "لا", "нет"];
const ALWAYS_CJK = ["いつも", "常に", "항상", "总是", "始终", "हमेशा", "دائما", "всегда"];

/** What `text`, a transcript, decides; null when it says nothing clear or contradicts itself. */
export function parseDecision(text: string): Decision | null {
  const plain = text.toLowerCase().normalize("NFD").replace(/[̀-ͯ]/g, "");
  const words = ` ${plain.replace(/[^\p{L}\p{N}\s]/gu, "").replace(/\s+/g, " ").trim()} `;
  const said = (latin: string[], other: string[]) => latin.some((w) => words.includes(` ${w} `)) || other.some((w) => text.includes(w));
  const yes = said(YES, YES_CJK);
  const no = said(NO, NO_CJK);
  const always = said(ALWAYS, ALWAYS_CJK);
  if (no) return yes || always ? null : "no";
  if (always) return "always";
  return yes ? "yes" : null;
}

/** Tools whose approval voice can give only once: deleting files, shell commands, other programs' tools. */
export const risky = (tool: string) => tool === "delete_file" || tool === "run_command" || tool.startsWith("mcp__");

/** The approval to send for `decision` on `tool`, or null when voice may not give it. */
export function approval(tool: string, decision: Decision | null): { allow: boolean; always: boolean } | null {
  if (decision === null) return null;
  if (decision === "always" && risky(tool)) return null;
  return { allow: decision !== "no", always: decision === "always" };
}
