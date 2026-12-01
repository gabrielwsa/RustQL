import Spinner from "./Spinner";
import { useState } from "react";
import { ConnectionConfig } from "../api";
import { ask } from "./Confirm";
import { t } from "../i18n";

/** o backend pede a senha SSH (ou a senha da chave) */
export const SSH_PASSWORD_REQUIRED = "SSH_PASSWORD_REQUIRED";
/** `SSH_HOSTKEY|host:porta|fingerprint`: servidor fora do known_hosts */
const HOSTKEY = "SSH_HOSTKEY|";

export const isHostKey = (msg: string) => msg.startsWith(HOSTKEY);

/** Pergunta se confia no servidor; devolve o fingerprint aceito ou null. */
export async function trustHostKey(msg: string): Promise<string | null> {
  const [, host, fp] = msg.split("|");
  const ok = await ask(`${t.sshHostUnknown}: ${host}\n\n${fp}\n\n${t.sshHostTrust}`);
  return ok ? fp : null;
}

interface Props {
  conn: ConnectionConfig;
  error: string | null;
  busy: boolean;
  onSubmit(password: string, remember: boolean): void;
  onClose(): void;
}

// senha do túnel SSH, como o PasswordPrompt
export default function SshPrompt({ conn, error, busy, onSubmit, onClose }: Props) {
  const [pw, setPw] = useState("");
  const ssh = conn.ssh;
  const title = ssh?.auth === "key" ? t.sshPassphraseFor : t.sshPasswordFor;
  return (
    <div className="overlay" onMouseDown={() => !busy && onClose()}>
      <form className="dialog narrow" onMouseDown={(e) => e.stopPropagation()}
        onSubmit={(e) => { e.preventDefault(); if (!busy) onSubmit(pw, true); }}>
        <h3>{title} {ssh?.user ? `${ssh.user}@` : ""}{ssh?.host}</h3>
        <input type="password" value={pw} autoFocus disabled={busy} onChange={(e) => setPw(e.target.value)} />
        {error && !busy && <div className="msg err">{error}</div>}
        <div className="buttons">
          {busy && <span className="connecting grow"><Spinner size={12} /> {t.connectingShort}</span>}
          <button type="button" disabled={busy} onClick={onClose}>{t.cancel}</button>
          <button type="submit" className="primary" disabled={busy}>{t.connect}</button>
        </div>
      </form>
    </div>
  );
}
