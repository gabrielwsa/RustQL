import Spinner from "./Spinner";
import { useState } from "react";
import { ConnectionConfig } from "../api";
import { t } from "../i18n";

interface Props {
  conn: ConnectionConfig;
  error: string | null;
  /** conexão em andamento: trava o formulário e mostra o progresso (Cancelar continua ativo) */
  busy: boolean;
  onSubmit(password: string, remember: boolean): void;
  onClose(): void;
}

export default function PasswordPrompt({ conn, error, busy, onSubmit, onClose }: Props) {
  const [pw, setPw] = useState("");
  return (
    <div className="overlay" onMouseDown={() => !busy && onClose()}>
      <form className="dialog narrow" onMouseDown={(e) => e.stopPropagation()}
        onSubmit={(e) => { e.preventDefault(); if (!busy) onSubmit(pw, true); }}>
        <h3>{t.passwordFor} {conn.user}@{conn.name}</h3>
        <input type="password" value={pw} autoFocus disabled={busy} onChange={(e) => setPw(e.target.value)} />
        {error && !busy && <div className="msg err">{error}</div>}
        <div className="buttons">
          {busy && <span className="connecting grow"><Spinner size={12} /> {t.connectingShort}</span>}
          {/* conectando: Cancelar abandona a tentativa (o resultado dela é ignorado) */}
          <button type="button" onClick={onClose}>{t.cancel}</button>
          <button type="submit" className="primary" disabled={busy}>{t.connect}</button>
        </div>
      </form>
    </div>
  );
}
