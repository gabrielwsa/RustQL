import { useEffect, useState } from "react";
import { t } from "../i18n";
import type { ConnectionConfig } from "../api";
import { policyOf, profileOf } from "../profiles";

// confirmação dentro do app (o confirm() nativo do WebKitGTK mostra a URL no título)
type Pending = { message: string; danger: boolean; info?: boolean; title?: string; detail?: string; resolve(ok: boolean): void };
// guardado na window: sobrevive a hot-reload do módulo (senão cai no alert nativo)
const g = window as unknown as { __dbvConfirm?: ((p: Pending) => void) | null };
const show = (p: Pending) => g.__dbvConfirm?.(p);
const hasHost = () => !!g.__dbvConfirm;

export function ask(message: string, danger = false): Promise<boolean> {
  return new Promise((resolve) => (hasHost() ? show({ message, danger, resolve }) : resolve(window.confirm(message))));
}

/** Só um aviso, com um botão OK. */
export function inform(message: string): Promise<boolean> {
  return new Promise((resolve) => (hasHost() ? show({ message, danger: false, info: true, resolve }) : (window.alert(message), resolve(true))));
}

/** Política do perfil da conexão antes de alterar dados/estrutura. `false` = não executar.
 *  `writes = false`: só leitura, nada a perguntar. */
export async function policyCheck(conn: ConnectionConfig | null | undefined, confirmMsg: string, writes = true): Promise<boolean> {
  if (!writes) return true;
  const p = policyOf(conn);
  if (p === "allow") return true;
  const name = profileOf(conn)?.name ?? "";
  if (p === "block") { await inform(`${t.policyBlocked} (${name})`); return false; }
  return ask(`[${name}] ${confirmMsg}`, true);
}

/** Filtro (WHERE/ORDER BY) que altera dados: perfil "Pedir confirmação" faz a pergunta do
 *  editor; sem perfil/"Permitir" pergunta também (o backend não roda sem `confirmed`).
 *  O perfil Bloquear o chamador trata antes (mostra o erro no lugar). */
export async function confirmWriteFilter(conn: ConnectionConfig | null | undefined): Promise<boolean> {
  if (policyOf(conn) === "allow") return ask(t.dfWriteAsk, true);
  return policyCheck(conn, t.prodConfirm);
}

export function ConfirmHost() {
  const [p, setP] = useState<Pending | null>(null);
  useEffect(() => { g.__dbvConfirm = setP; return () => { if (g.__dbvConfirm === setP) g.__dbvConfirm = null; }; }, []);
  // Enter confirma e Esc cancela, onde quer que esteja o foco (captura: antes do grid/editor)
  useEffect(() => {
    if (!p) return;
    const k = (e: KeyboardEvent) => {
      if (e.key !== "Enter" && e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      p.resolve(e.key === "Enter" || !!p.info);
      setP(null);
    };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [p]);
  if (!p) return null;
  const done = (ok: boolean) => { p.resolve(ok); setP(null); };
  return (
    <div className="overlay" onMouseDown={() => done(false)}>
      <div className="dialog narrow" onMouseDown={(e) => e.stopPropagation()}
>
        {p.title && <h3 className="alert-title">{"\uf071"} {p.title}</h3>}
        <p className={p.danger && !p.title ? "confirm-text err" : "confirm-text"}>{p.message}</p>
        {p.detail && <pre className="alert-detail">{p.detail}</pre>}
        <div className="buttons">
          {!p.info && <button onClick={() => done(false)}>{t.cancel} <span className="key-hint">(Esc)</span></button>}
          <button className={p.danger && !p.info ? "danger" : "primary"} autoFocus onClick={() => done(true)}>OK <span className="key-hint">(Enter)</span></button>
        </div>
      </div>
    </div>
  );
}
