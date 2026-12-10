// Spoken answers to an approval. Misheard words must never authorize a destructive tool on their own: a yes
// counts only when the whole utterance says it, anything unclear is no decision, and "always" for a risky
// tool is left to a click.

export type Decision = "yes" | "no" | "always";

// Alternatives of one regular expression each, as `plain` leaves text: lower case, no accents, no apostrophes.
const YES =
  "yes|yeah|yep|yup|sure|ok|okay|(?:allow|approve)(?: it)?|approved|go ahead|do it|run it|sim|pode(?: sim)?|claro|manda|aprovado|" +
  "si|vale|adelante|de acuerdo|oui|daccord|bien sur|vas y|allez y|klar|in ordnung|evet|tamam|haan|да|хорошо|конечно|हाँ|हां|ठीक है|نعم|موافق";
// Words that are a yes in one language and something else in others ("já" is "already" in Portuguese, "ya" in Spanish).
const YES_IN: Record<string, string | undefined> = { de: "ja", ru: "da", id: "ya|boleh" };
const ALWAYS = "always|sempre|siempre|toujours|immer|vsegda|selalu|her zaman|hamesha|всегда|हमेशा|دائما";
// Around a yes these change nothing.
const POLITE =
  "please|thanks|thank you|por favor|obrigad[oa]|gracias|sil (?:vous|te) plait|merci|bitte|danke|lutfen|tesekkurler|tolong|terima kasih|" +
  "пожалуйста|спасибо|कृपया|जी|धन्यवाद|من فضلك|شكرا";
const NO =
  "(?:do not|dont|never|not) (?:(?:allow|approve|do|run)(?: it)?|ok|okay)|no|nope|nah|not|never|dont|stop|cancel|deny|nao|nunca|jamais|" +
  "cancela|jamas|non|pas|nein|nicht|nie|niemals|net|nikogda|hayir|asla|olmaz|iptal|tidak|jangan|bukan|nahi|nahin|" +
  "нет|не|никогда|нельзя|стоп|отмена|नहीं|मत|ना|لا|كلا|أبدا";

// Scripts without spaces between words are matched inside the text.
const YES_CJK = "はい|ええ|うん|どうぞ|許可(?:します|する)?|네|예|응|그래요?|좋아요?|허용|승인|是的?|好的?|对|行|可以|允许|同意|批准";
const ALWAYS_CJK = "いつも|常に|항상|总是|始终";
const POLITE_CJK = "お願いします|부탁(?:해요|합니다)|请|谢谢";
const NO_CJK =
  "いいえ|いや|だめ|ダメ|駄目|やめ|ないで|ません|아니요?|안 ?돼요?|하지 ?마|싫|절대|不(?:是的?|好|对|行|可以|要|用|允许|同意|批准)?|否|别|取消|拒绝";

// The breve stays: without it the Russian й would become и.
const plain = (text: string) =>
  text
    .toLowerCase()
    .replace(/ı/g, "i")
    .normalize("NFD")
    .replace(/[\u0300-\u0305\u0307-\u036f\u064b-\u0652]/g, "")
    .normalize("NFC")
    .replace(/['’`]/g, "")
    .replace(/[^\p{L}\p{M}\p{N}]+/gu, " ")
    .trim();

/** What `text`, a transcript in `lang`, decides; null when it says nothing clear, asks, or contradicts itself. */
export function parseDecision(text: string, lang = "en"): Decision | null {
  if (/[?？؟]/.test(text)) return null;
  const own = YES_IN[lang.split("-")[0]];
  const yes = own ? `${YES}|${own}` : YES;
  const some = (words: string, cjk: string) => new RegExp(`(?<= |^)(?:${words})(?= |$)|${cjk}`, "gu");
  const only = new RegExp(`^(?:(?:${yes}|${ALWAYS}|${POLITE})(?: |$)|(?:${YES_CJK}|${ALWAYS_CJK}|${POLITE_CJK}) ?)+$`, "u");
  const said = plain(text);
  const rest = said.replace(some(NO, NO_CJK), " ");
  const always = some(ALWAYS, ALWAYS_CJK).test(rest);
  const agrees = always || some(yes, YES_CJK).test(rest);
  if (rest !== said) return agrees ? null : "no";
  if (!agrees || !only.test(said)) return null;
  return always ? "always" : "yes";
}

/** Tools whose approval voice can give only once: deleting files, shell commands, other programs' tools. */
export const risky = (tool: string) => tool === "delete_file" || tool === "run_command" || tool.startsWith("mcp__");

/** The approval to send for `decision` on `tool`, or null when voice may not give it. */
export function approval(tool: string, decision: Decision | null): { allow: boolean; always: boolean } | null {
  if (decision === null) return null;
  if (decision === "always" && risky(tool)) return null;
  return { allow: decision !== "no", always: decision === "always" };
}
