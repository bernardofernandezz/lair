import { useState } from "react";
import { BrandMark } from "./Brand";
import { messages } from "./i18n";

const T = messages("gate");

type Props = { error?: string; attempt: number; onSubmit: (token: string) => Promise<void> };

export function Gate({ error, attempt, onSubmit }: Props) {
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);

  return (
    <div className="standalone">
      <form
        className="gate-card"
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          await onSubmit(token);
          setBusy(false);
        }}
      >
        <div className="standalone-brand">
          <BrandMark size={30} />
          <span className="wordmark">lair</span>
        </div>
        <label htmlFor="token" className="gate-title">
          {T.ask}
        </label>
        <p className="gate-sub">{T.sub}</p>
        <div className="gate-row">
          <input
            id="token"
            type="password"
            autoComplete="current-password"
            autoFocus
            placeholder={T.placeholder}
            value={token}
            onChange={(e) => setToken(e.target.value)}
            aria-invalid={!!error}
            aria-describedby={error ? "token-error" : undefined}
          />
          <button className="solid" disabled={!token || busy}>
            {T.enter}
          </button>
        </div>
        {error && (
          <p key={attempt} id="token-error" className="error" role="alert">
            {error}
          </p>
        )}
        <p className="hint">
          {T.hint1}
          <code>--token</code>
          {T.hint2}
          <code>LAIR_TOKEN</code>
          {T.hint3}
        </p>
      </form>
    </div>
  );
}
