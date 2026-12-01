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

const fmtTime = (ms: number) => {
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
};

/** Histórico de consultas (Ctrl+H): busca e duplo clique para inserir no editor. */
export default function HistoryPanel({ version, onInsert, onError }: Props) {
  const [filter, setFilter] = useState("");
  const [items, setItems] = useState<HistoryEntry[]>([]);
  const [sel, setSel] = useState<number | null>(null);
  const [reload, setReload] = useState(0);

  useEffect(() => {
    let alive = true;
    const h = setTimeout(() => {
      editorApi.historyList(filter, 500)
        .then((l) => { if (alive) { setItems(l); setSel(null); } })
        .catch((e) => onError(String(e)));
    }, 200);
    return () => { alive = false; clearTimeout(h); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filter, version, reload]);

  const clear = async () => {
    if (!(await ask(t.edClearHistoryConfirm, true))) return;
    try { await editorApi.historyClear(); setReload((n) => n + 1); } catch (e) { onError(String(e)); }
  };

  return (
    <div className="history">
      <div className="history-bar">
        <input autoFocus placeholder={t.edSearchHistory} value={filter} spellCheck={false}
          onChange={(e) => setFilter(e.target.value)} />
        <span className="muted small">{t.edHistoryHint}</span>
        <button className="icon" title={t.refresh} onClick={() => setReload((n) => n + 1)}>{"\uf021"}</button>
        <button className="icon" title={t.edClearHistory} onClick={clear}>{"\uf1f8"}</button>
      </div>
      <div className="history-list">
        {items.length === 0 ? <p className="muted pad">{t.edHistoryEmpty}</p> : (
          <table className="grid">
            <thead>
              <tr><th>{t.edWhen}</th><th>{t.edConn}</th><th>{t.edTime}</th><th>{t.edRows}</th><th>SQL</th></tr>
            </thead>
            <tbody>
              {items.map((h, i) => (
                <tr key={i} className={(sel === i ? "sel " : "") + (h.ok ? "" : "err")} title={h.error ?? h.sql.slice(0, 2000)}
                  onClick={() => setSel(i)} onDoubleClick={() => onInsert(h.sql)}>
                  <td className="muted">{fmtTime(h.at)}</td>
                  <td>{h.conn_name}</td>
                  <td className="int">{h.duration_ms} ms</td>
                  <td className="int">{h.rows ?? ""}</td>
                  <td className="history-sql">{h.sql.replace(/\s+/g, " ").slice(0, 400)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
