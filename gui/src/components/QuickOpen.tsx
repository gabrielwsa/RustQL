import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../i18n";
import Spinner from "./Spinner";
import type { ConnectionConfig } from "../api";
import { ProfileDot } from "./ProfileEditor";

export interface Hit {
  conn_id: string;
  conn_name: string;
  path: string[];
  kind: "table" | "view";
  schema: string | null;
  name: string;
}

interface Props {
  connectedCount: number;
  /** cor do perfil de cada conexão */
  conns: ConnectionConfig[];
  onOpen(hit: Hit, alt: boolean): void;
  onClose(): void;
}

/** Ctrl+K: busca tabelas/views em todas as conexões abertas */
export default function QuickOpen({ connectedCount, conns, onOpen, onClose }: Props) {
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<Hit[]>([]);
  const [skipped, setSkipped] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [sel, setSel] = useState(0);
  const list = useRef<HTMLDivElement>(null);
  const seq = useRef(0);

  // busca com atraso curto; resposta antiga é descartada
  useEffect(() => {
    const my = ++seq.current;
    if (!q.trim()) { setHits([]); setSkipped([]); setBusy(false); return; }
    setBusy(true);
    const h = setTimeout(() => {
      invoke<{ hits: Hit[]; skipped: string[] }>("search_objects", { query: q, limit: 40 }).then(
        (r) => { if (my === seq.current) { setHits(r.hits); setSkipped(r.skipped); setSel(0); setBusy(false); } },
        () => { if (my === seq.current) { setHits([]); setBusy(false); } },
      );
    }, 180);
    return () => clearTimeout(h);
  }, [q]);

  useEffect(() => {
    list.current?.querySelector(".qo-item.sel")?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  const key = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") onClose();
    else if (e.key === "ArrowDown") { e.preventDefault(); setSel((s) => Math.min(s + 1, hits.length - 1)); }
    else if (e.key === "ArrowUp") { e.preventDefault(); setSel((s) => Math.max(s - 1, 0)); }
    else if (e.key === "Enter" && hits[sel]) { e.preventDefault(); onOpen(hits[sel], e.altKey || e.shiftKey); }
  };

  return (
    <div className="overlay qo-overlay" onMouseDown={onClose}>
      <div className="qo" onMouseDown={(e) => e.stopPropagation()}>
        <div className="qo-input">
          <span className="muted">{"\uf002"}</span>
          <input autoFocus value={q} placeholder={t.qoPlaceholder} spellCheck={false}
            onChange={(e) => setQ(e.target.value)} onKeyDown={key} />
          {busy && <Spinner size={13} />}
        </div>
        <div className="qo-list" ref={list}>
          {connectedCount === 0 && <div className="qo-empty">{t.qoNoConn}</div>}
          {connectedCount > 0 && q.trim() && !busy && hits.length === 0 && <div className="qo-empty">{t.qoNothing}</div>}
          {hits.map((h, i) => (
            <div key={`${h.conn_id}|${h.path.join("|")}`} className={"qo-item" + (i === sel ? " sel" : "")}
              onMouseMove={() => setSel(i)} onClick={(e) => onOpen(h, e.altKey || e.shiftKey)}>
              <span className="kind">{h.kind === "view" ? "\uf06e" : "\uf0ce"}</span>
              <span className="qo-name">{h.name}</span>
              {h.schema && <span className="muted">{h.schema}</span>}
              <span className="qo-conn"><ProfileDot conn={conns.find((c) => c.id === h.conn_id)} />{h.conn_name}</span>
            </div>
          ))}
        </div>
        <div className="qo-foot muted">
          <span>{t.qoHint}</span>
          {skipped.length > 0 && <span className="qo-skip" title={skipped.join(", ")}>{t.qoSkipped}: {skipped.join(", ")}</span>}
        </div>
      </div>
    </div>
  );
}
