import { useEffect, useState } from "react";
import { t } from "../i18n";
import { ask } from "../components/Confirm";
import { editorApi, HistoryEntry } from "./api";

interface Props {
  /** muda a cada execução, para recarregar a lista */
  version: number;
  onInsert(sql: string): void;
  onError(msg: string): void;
}

const p2 = (n: number) => String(n).padStart(2, "0");
const hhmm = (d: Date) => `${p2(d.getHours())}:${p2(d.getMinutes())}:${p2(d.getSeconds())}`;

/** título do grupo: Hoje, Ontem ou a data */
function dayLabel(ms: number): string {
  const d = new Date(ms), now = new Date();
  const start = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diff = Math.round((start(now) - start(d)) / 86400000);
  if (diff === 0) return t.histToday;
  if (diff === 1) return t.histYesterday;
  return `${p2(d.getDate())}/${p2(d.getMonth() + 1)}/${d.getFullYear()}`;
}

/** Histórico de consultas (painel lateral, Ctrl+H): busca, agrupado por dia; clique insere no editor. */
export default function HistoryPanel({ version, onInsert, onError }: Props) {
  const [filter, setFilter] = useState("");
  const [items, setItems] = useState<HistoryEntry[]>([]);
  const [reload, setReload] = useState(0);

  useEffect(() => {
    let alive = true;
    const h = setTimeout(() => {
      editorApi.historyList(filter, 500)
        .then((l) => { if (alive) setItems(l); })
        .catch((e) => onError(String(e)));
    }, 200);
    return () => { alive = false; clearTimeout(h); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filter, version, reload]);

  const clear = async () => {
    if (!(await ask(t.edClearHistoryConfirm, true))) return;
    try { await editorApi.historyClear(); setReload((n) => n + 1); } catch (e) { onError(String(e)); }
  };

  let lastDay = "";
  return (
    <>
      <div className="sd-bar">
        <input autoFocus placeholder={t.edSearchHistory} value={filter} spellCheck={false}
          onChange={(e) => setFilter(e.target.value)} />
        <button className="icon" title={t.refresh} onClick={() => setReload((n) => n + 1)}>{"\uf021"}</button>
        <button className="icon" title={t.edClearHistory} onClick={clear}>{"\uf1f8"}</button>
      </div>
      <div className="sd-list">
        {items.length === 0 && <p className="muted pad">{t.edHistoryEmpty}</p>}
        {items.map((h, i) => {
          const day = dayLabel(h.at);
          const head = day !== lastDay;
          lastDay = day;
          return (
            <div key={i}>
              {head && <div className="sd-day">{day}</div>}
              <div className={"sd-item" + (h.ok ? "" : " err")} title={`${h.error ? h.error + "\n\n" : ""}${h.sql.slice(0, 2000)}\n\n${t.histPick}`}
                onClick={() => onInsert(h.sql)}>
                <div className="sd-meta">
                  <span><span className="sd-ic">{h.ok ? "\uf00c" : "\uf00d"}</span> {hhmm(new Date(h.at))} · {h.conn_name}</span>
                  <span>{h.ok ? `${h.rows != null ? `${h.rows} · ` : ""}${h.duration_ms} ms` : t.rtError}</span>
                </div>
                <div className="sd-sql">{h.sql.replace(/\s+/g, " ").slice(0, 300)}</div>
              </div>
            </div>
          );
        })}
      </div>
    </>
  );
}
