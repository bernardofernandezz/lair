import { useCallback, useEffect, useState } from "react";
import type { Api, Pairing } from "../api";
import { pick } from "../i18n";

const T = pick({
  en: {
    title: "Local network",
    lanOn: "Discovery is on: lair nodes on this network show up below. None is trusted until it is paired.",
    lanOff1: "Discovery is off. Restart with ",
    lanOff2: " to find lair nodes on this network; you can still pair with one by its address.",
    seen: "Seen on this network",
    noneSeen: "No other lair node answered on this network yet.",
    paired: "Paired",
    pairWith: "Pair with",
    noPaired: "No machine is paired with this one.",
    showCode: "Pair this machine",
    newCode: "New code",
    codeHint: (name: string, left: string) => `Enter it on the other machine within ${left}, with this one's name: ${name}. One use only.`,
    expired: "The code expired; ask for a new one.",
    node: "Machine",
    nodeHint: "Its name as seen on this network, or host:port.",
    code: "Code",
    pair: "Pair",
    pairedWith: (n: string) => `Paired with ${n}; its models show up as model@${n}.`,
    forget: "Forget",
    confirmForget: (n: string) => `Forget ${n}? It can't use this machine any more until you pair again.`,
    forgot: (n: string) => `Forgot ${n}.`,
  },
  pt: {
    title: "Rede local",
    lanOn: "A descoberta está ligada: os nós lair desta rede aparecem abaixo. Nenhum é confiável antes de parear.",
    lanOff1: "A descoberta está desligada. Reinicie com ",
    lanOff2: " para achar nós lair nesta rede; ainda dá para parear com um pelo endereço.",
    seen: "Vistos nesta rede",
    noneSeen: "Nenhum outro nó lair respondeu nesta rede ainda.",
    paired: "Pareadas",
    pairWith: "Parear com",
    noPaired: "Nenhuma máquina está pareada com esta.",
    showCode: "Parear esta máquina",
    newCode: "Novo código",
    codeHint: (name: string, left: string) => `Digite-o na outra máquina em até ${left}, com o nome desta: ${name}. Vale uma vez só.`,
    expired: "O código expirou; peça um novo.",
    node: "Máquina",
    nodeHint: "O nome dela visto nesta rede, ou host:porta.",
    code: "Código",
    pair: "Parear",
    pairedWith: (n: string) => `Pareada com ${n}; os modelos dela aparecem como modelo@${n}.`,
    forget: "Esquecer",
    confirmForget: (n: string) => `Esquecer ${n}? Ela não poderá mais usar esta máquina até parear de novo.`,
    forgot: (n: string) => `${n} esquecida.`,
  },
});

// shortcut: polls for nodes appearing on mDNS every 5 s while the tab is open; push them if that gets heavy.
const POLL_MS = 5000;

const clock = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;

/** `lair pair` in Settings: show a code, pair with a node seen on the LAN (or host:port), forget one. */
export function LanPairing({ api, say, onPaired }: { api: Api; say: (text: string, ok?: boolean) => void; onPaired: () => void }) {
  const [info, setInfo] = useState<Pairing | null>(null);
  const [shown, setShown] = useState<{ code: string; name: string; until: number } | null>(null);
  const [now, setNow] = useState(Date.now());
  const [node, setNode] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(() => {
    api.pairing().then(setInfo, () => {});
  }, [api]);
  useEffect(() => {
    refresh();
    const t = setInterval(refresh, POLL_MS);
    return () => clearInterval(t);
  }, [refresh]);
  useEffect(() => {
    if (!shown) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [shown]);

  const fail = (e: unknown) => say((e as Error).message, false);
  const showCode = () =>
    api.pairCode().then((c) => (setNow(Date.now()), setShown({ code: c.code, name: c.name, until: Date.now() + c.expires_in * 1000 })), fail);
  const pair = async () => {
    setBusy(true);
    try {
      const { name } = await api.pair(code.replace(/\s/g, ""), node.trim());
      say(T.pairedWith(name));
      setCode("");
      setNode("");
      refresh();
      onPaired();
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };
  const forget = (name: string) => {
    if (!confirm(T.confirmForget(name))) return;
    api.forgetPair(name).then(() => (say(T.forgot(name)), refresh(), onPaired()), fail);
  };

  if (!info) return null;
  const left = shown ? Math.max(0, Math.round((shown.until - now) / 1000)) : 0;
  const unpaired = info.seen.filter((n) => !n.paired);
  return (
    <section className="discovered lan-pairing" aria-label={T.title}>
      <h3>{T.title}</h3>
      <p className="hint">
        {info.lan ? (
          T.lanOn
        ) : (
          <>
            {T.lanOff1}
            <code>lair serve --lan</code>
            {T.lanOff2}
          </>
        )}
      </p>

      <div className="pair-show">
        <button type="button" className={shown ? "ghost" : "solid"} onClick={showCode}>
          {shown ? T.newCode : T.showCode}
        </button>
        {shown && left > 0 && (
          <>
            <output className="pair-code mono" aria-label={T.code}>
              {shown.code.slice(0, 3)} {shown.code.slice(3)}
            </output>
            <p className="hint" aria-live="polite">
              {T.codeHint(shown.name, clock(left))}
            </p>
          </>
        )}
        {shown && left === 0 && <p className="hint">{T.expired}</p>}
      </div>

      <form
        className="set-grid pair-form"
        onSubmit={(e) => {
          e.preventDefault();
          pair();
        }}
      >
        <h3>{T.pairWith}</h3>
        <label htmlFor="pair-node">{T.node}</label>
        <input
          id="pair-node"
          list="pair-seen"
          value={node}
          onChange={(e) => setNode(e.target.value)}
          placeholder="192.168.1.20:8080"
          autoComplete="off"
          required
        />
        <datalist id="pair-seen">
          {unpaired.map((n) => (
            <option key={n.name} value={n.name}>
              {n.addr}
            </option>
          ))}
        </datalist>
        <p className="hint">{T.nodeHint}</p>
        <label htmlFor="pair-code">{T.code}</label>
        <input
          id="pair-code"
          className="mono"
          value={code}
          onChange={(e) => setCode(e.target.value)}
          inputMode="numeric"
          autoComplete="one-time-code"
          pattern="\s*\d{3}\s?\d{3}\s*"
          placeholder="123456"
          required
        />
        <div className="editor-actions">
          <button className="solid" disabled={busy}>
            {T.pair}
          </button>
        </div>
      </form>

      {info.lan && (
        <>
          <h3>{T.seen}</h3>
          {info.seen.length === 0 && <p className="hint">{T.noneSeen}</p>}
          <ul className="skill-list">
            {info.seen.map((n) => (
              <li key={n.name}>
                <div className="skill-main">
                  <span className="skill-name">{n.name}</span>
                  <span className="skill-desc mono">{n.addr}</span>
                </div>
                <div className="skill-actions">
                  {n.paired ? (
                    <span className="badge is-live">{T.paired}</span>
                  ) : (
                    <button type="button" className="ghost" onClick={() => (setNode(n.name), document.getElementById("pair-code")?.focus())}>
                      {T.pair}
                    </button>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </>
      )}

      <h3>{T.paired}</h3>
      {info.paired.length === 0 && <p className="hint">{T.noPaired}</p>}
      <ul className="skill-list">
        {info.paired.map((n) => (
          <li key={n.name}>
            <div className="skill-main">
              <span className="skill-name">{n.name}</span>
              <span className="skill-desc mono">{n.addr}</span>
            </div>
            <div className="skill-actions">
              <button type="button" className="ghost" onClick={() => forget(n.name)}>
                {T.forget}
              </button>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
