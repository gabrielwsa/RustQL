import { useState } from "react";
import { createPortal } from "react-dom";
import { t } from "../i18n";
import { type NeedKey, setVirtualKey, virtualKey } from "./edit";

// Tabela sem chave primária: o usuário escolhe uma ou mais colunas como ID virtual
// (identifica a linha no UPDATE/DELETE). Cada alteração tem que afetar 1 linha só;
// se o ID repetir, o salvar falha e nada é gravado.

export default function VirtualKeyDialog({ need, onDone }: { need: NeedKey; onDone(saved: boolean): void }) {
  const cur = virtualKey(need.connId, need.schema, need.name);
  const [sel, setSel] = useState<string[]>(() => cur ?? []);
  const toggle = (n: string) => setSel((s) => (s.includes(n) ? s.filter((x) => x !== n) : [...s, n]));
  // ordem da tabela, não a dos cliques
  const ordered = need.columns.map((c) => c.name).filter((n) => sel.includes(n));
  const save = () => { if (!ordered.length) return; setVirtualKey(need.connId, need.schema, need.name, ordered); onDone(true); };
  const remove = () => { setVirtualKey(need.connId, need.schema, need.name, null); onDone(true); };
  const title = need.schema ? `${need.schema}.${need.name}` : need.name;

  return createPortal(
    <div className="overlay" onMouseDown={() => onDone(false)}>
      <div className="dialog vk-dialog" onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") { e.stopPropagation(); onDone(false); }
          else if (e.key === "Enter" && e.ctrlKey) { e.preventDefault(); save(); }
        }}>
        <h3>{"\uf084"} {t.vkTitle} <span className="muted">{title}</span></h3>
        <p className="muted small">{t.vkHint}</p>
        <label className="vk-row vk-all">
          <input type="checkbox" checked={sel.length === need.columns.length}
            ref={(el) => { if (el) el.indeterminate = sel.length > 0 && sel.length < need.columns.length; }}
            onChange={(e) => setSel(e.target.checked ? need.columns.map((c) => c.name) : [])} />
          <span className="vk-name">{t.vkAll}</span>
          <span className="vk-type muted">{need.columns.length} {t.vkCols}</span>
        </label>
        <div className="vk-list">
          {need.columns.map((c, i) => (
            <label key={c.name} className={"vk-row" + (sel.includes(c.name) ? " on" : "") + (c.inResult ? "" : " out")}
              title={c.inResult ? undefined : t.vkNotInResult}>
              <input type="checkbox" autoFocus={i === 0} checked={sel.includes(c.name)} onChange={() => toggle(c.name)} />
              <span className="vk-name">{c.name}</span>
              <span className="vk-type muted">{c.type.toLowerCase()}{c.nullable ? "" : " not null"}</span>
            </label>
          ))}
        </div>
        {ordered.length > 0 && <p className="vk-sel">{t.vkSelected}: <b>{ordered.join(", ")}</b></p>}
        {ordered.some((n) => !need.columns.find((c) => c.name === n)?.inResult) && <p className="vk-warn">{"\uf071"} {t.vkNotInResult}</p>}
        <div className="buttons">
          {cur && <button onClick={remove}>{t.vkRemove}</button>}
          <span style={{ flex: 1 }} />
          <button onClick={() => onDone(false)}>{t.cancel}</button>
          <button className="primary" disabled={!ordered.length} onClick={save}>{t.vkUse}</button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
