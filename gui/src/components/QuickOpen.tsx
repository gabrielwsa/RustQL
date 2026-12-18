import { Fragment, useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../i18n";
import { animMs } from "../settings";
import Spinner from "./Spinner";
import type { ConnectionConfig } from "../api";
import { ProfileDot } from "./ProfileEditor";

export interface Hit {
  conn_id: string;
  conn_name: string;
  path: string[];
  kind: "table" | "view" | "function" | "procedure";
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

/** coluna da prévia (mesmo formato do autocomplete: detail = tipo) */
interface Col { name: string; detail?: string | null }
type Preview = { cols: Col[] } | { err: true } | null;

const MAX_COLS = 14;
const KIND_IC: Record<Hit["kind"], string> = { table: "\uf0ce", view: "\uf06e", function: "\uf121", procedure: "\uf121" };
const isRoutine = (h: Hit) => h.kind === "function" || h.kind === "procedure";
const hitKey = (h: Hit) => `${h.conn_id}|${h.path.join("|")}`;

/** nome com o trecho digitado destacado (sem diferenciar maiúsculas) */
function Marked({ text, part }: { text: string; part: string }) {
  const i = part ? text.toLowerCase().indexOf(part.toLowerCase()) : -1;
  if (i < 0) return <>{text}</>;
  return <>{text.slice(0, i)}<mark>{text.slice(i, i + part.length)}</mark>{text.slice(i + part.length)}</>;
}

/**
 * Ctrl+K: busca tabelas/views em todas as conexões abertas. Ao digitar o ponto, o que veio
 * antes vira a etiqueta do schema (Backspace no campo vazio desfaz); à direita, as colunas
 * da tabela selecionada.
 */
export default function QuickOpen({ connectedCount, conns, onOpen, onClose }: Props) {
  const [schema, setSchema] = useState<string | null>(null);
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<Hit[]>([]);
  const [skipped, setSkipped] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [sel, setSel] = useState(0);
  const [preview, setPreview] = useState<Preview>(null);
  const list = useRef<HTMLDivElement>(null);
  const seq = useRef(0);
  const cols = useRef(new Map<string, Col[]>());
  // animação da lista: o que some esmaece no lugar, o que fica desliza até a posição nova
  // e o que chega aparece esmaecendo (só transform/opacity)
  const rowEls = useRef(new Map<string, HTMLDivElement>());
  const boxes = useRef(new Map<string, { top: number; left: number; width: number }>());
  const hitsRef = useRef(hits);
  hitsRef.current = hits;
  const [leaving, setLeaving] = useState<{ h: Hit; top: number; left: number; width: number }[]>([]);
  const applyHits = (next: Hit[]) => {
    if (animMs() > 0) {
      const keep = new Set(next.map(hitKey));
      setLeaving(hitsRef.current.filter((h) => !keep.has(hitKey(h)))
        .flatMap((h) => { const b = boxes.current.get(hitKey(h)); return b ? [{ h, ...b }] : []; }));
    }
    setHits(next);
  };
  useLayoutEffect(() => {
    const ms = animMs();
    const now = new Map<string, { top: number; left: number; width: number }>();
    rowEls.current.forEach((el, k) => {
      const top = el.offsetTop;
      now.set(k, { top, left: el.offsetLeft, width: el.offsetWidth });
      if (!ms) return;
      const old = boxes.current.get(k);
      if (!old) el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: ms, easing: "ease" });
      else if (old.top !== top) el.animate([{ transform: `translateY(${old.top - top}px)` }, { transform: "none" }], { duration: ms, easing: "ease" });
    });
    boxes.current = now;
  }, [hits]);

  const query = schema !== null ? `${schema}.${q}` : q;

  // busca com atraso curto; resposta antiga é descartada
  useEffect(() => {
    const my = ++seq.current;
    if (!query.trim()) { applyHits([]); setSkipped([]); setBusy(false); return; }
    setBusy(true);
    const h = setTimeout(() => {
      invoke<{ hits: Hit[]; skipped: string[] }>("search_objects", { query, limit: 40 }).then(
        (r) => { if (my === seq.current) { applyHits(r.hits); setSkipped(r.skipped); setSel(0); setBusy(false); } },
        () => { if (my === seq.current) { applyHits([]); setBusy(false); } },
      );
    }, 180);
    return () => clearTimeout(h);
  }, [query]);

  useEffect(() => {
    list.current?.querySelector(".qo-item.sel")?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  // prévia das colunas da selecionada (do cache do autocomplete; senão, do banco)
  const cur = hits[sel];
  useEffect(() => {
    if (!cur || isRoutine(cur)) { setPreview(null); return; }
    const k = hitKey(cur);
    const got = cols.current.get(k);
    if (got) { setPreview({ cols: got }); return; }
    setPreview(null);
    let live = true;
    const h = setTimeout(() => {
      invoke<Col[]>("completion_columns", { id: cur.conn_id, schema: cur.schema ?? "", table: cur.name }).then(
        (c) => { cols.current.set(k, c); if (live) setPreview({ cols: c }); },
        () => { if (live) setPreview({ err: true }); },
      );
    }, 120);
    return () => { live = false; clearTimeout(h); };
  }, [cur]);

  const change = (v: string) => {
    // ponto digitado/colado: o que vem antes vira a etiqueta do schema
    const dot = v.indexOf(".");
    if (schema === null && dot > 0) {
      setSchema(v.slice(0, dot).trim().replace(/^["`[]|["`\]]$/g, ""));
      setQ(v.slice(dot + 1));
    } else setQ(v);
  };

  const key = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Escape") onClose();
    else if (e.key === "ArrowDown") { e.preventDefault(); setSel((s) => Math.min(s + 1, hits.length - 1)); }
    else if (e.key === "ArrowUp") { e.preventDefault(); setSel((s) => Math.max(s - 1, 0)); }
    else if (e.key === "Enter" && hits[sel]) { e.preventDefault(); onOpen(hits[sel], e.altKey || e.shiftKey); }
    else if (e.key === "Backspace" && schema !== null && e.currentTarget.selectionStart === 0 && e.currentTarget.selectionEnd === 0) {
      // desfaz a etiqueta: volta o schema para o texto
      e.preventDefault();
      setQ(schema + q);
      setSchema(null);
    } else if (e.key === "Tab" && schema === null && cur?.schema) {
      // Tab: fixa o schema da selecionada
      e.preventDefault();
      setSchema(cur.schema);
      setQ("");
    }
  };


  const rowBody = (h: Hit) => (
    <>
      <span className="kind">{KIND_IC[h.kind]}</span>
      <span className="qo-name">
        {h.schema && <span className="muted">{h.schema}.</span>}
        <Marked text={h.name} part={q.trim()} />
      </span>
      <span className="qo-conn"><ProfileDot conn={conns.find((c) => c.id === h.conn_id)} />{h.conn_name}</span>
    </>
  );

  return (
    <div className="overlay qo-overlay" onMouseDown={onClose}>
      <div className="qo" onMouseDown={(e) => e.stopPropagation()}>
        <div className="qo-input">
          <span className="muted">{"\uf002"}</span>
          <div className="qo-field">
            {schema !== null && <span className="qo-chip" title={t.qoChipHint}>{schema}</span>}
            <input autoFocus value={q} placeholder={schema !== null ? "" : t.qoPlaceholder} spellCheck={false}
              onChange={(e) => change(e.target.value)} onKeyDown={key} />
          </div>
          {busy && <Spinner size={13} />}
        </div>
        <div className="qo-body">
          <div className="qo-list" ref={list}>
            {connectedCount === 0 && <div className="qo-empty">{t.qoNoConn}</div>}
            {connectedCount > 0 && query.trim() && !busy && hits.length === 0 && <div className="qo-empty">{t.qoNothing}</div>}
            {hits.map((h, i) => {
              const k = hitKey(h);
              return (
                <div key={k} ref={(el) => { if (el) rowEls.current.set(k, el); else rowEls.current.delete(k); }}
                  className={"qo-item" + (i === sel ? " sel" : "")}
                  onMouseMove={() => setSel(i)} onClick={(e) => onOpen(h, e.altKey || e.shiftKey)}>
                  {rowBody(h)}
                </div>
              );
            })}
            {leaving.map(({ h, top, left, width }) => (
              <div key={"out|" + hitKey(h)} className="qo-item qo-leave" style={{ top, left, width }} aria-hidden="true"
                onAnimationEnd={() => setLeaving((l) => l.filter((x) => x.h !== h))}>
                {rowBody(h)}
              </div>
            ))}
          </div>
          {cur && (
            <div className="qo-preview">
              <div className="qo-pv-title">{cur.name}</div>
              <div className="qo-pv-sub muted">
                {cur.kind === "view" ? t.qoView : cur.kind === "function" ? t.qoFunction : cur.kind === "procedure" ? t.qoProcedure : t.qoTable}
                {!isRoutine(cur) && preview && "cols" in preview && <> · {t.qoCols.replace("{0}", String(preview.cols.length))}</>}
              </div>
              {isRoutine(cur) && <div className="muted">{t.qoRoutineHint}</div>}
              {!isRoutine(cur) && !preview && <div className="qo-pv-wait"><Spinner size={12} /></div>}
              {preview && "err" in preview && <div className="muted">{t.qoColsErr}</div>}
              {preview && "cols" in preview && (
                <div className="qo-pv-cols">
                  {preview.cols.slice(0, MAX_COLS).map((c) => (
                    <Fragment key={c.name}>
                      <span className="qo-pv-name">{c.name}</span>
                      <span className="qo-pv-type muted">{(c.detail ?? "").toLowerCase()}</span>
                    </Fragment>
                  ))}
                  {preview.cols.length > MAX_COLS && (
                    <span className="muted qo-pv-more">{t.qoMoreCols.replace("{0}", String(preview.cols.length - MAX_COLS))}</span>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
        <div className="qo-foot muted">
          <span>{t.qoHint}</span>
          {skipped.length > 0 && <span className="qo-skip" title={skipped.join(", ")}>{t.qoSkipped}: {skipped.join(", ")}</span>}
        </div>
      </div>
    </div>
  );
}
