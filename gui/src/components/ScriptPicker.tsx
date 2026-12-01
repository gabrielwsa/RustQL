// F3: busca os scripts da pasta pelo nome e pelo conteúdo e abre o escolhido
import { useEffect, useRef, useState } from "react";
import { editorApi, type ScriptEntry } from "../editor/api";
import { t } from "../i18n";

type Hit = ScriptEntry & { line: [number, string] | null };

const when = (s: number) => new Date(s * 1000).toLocaleString([], { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });

/** destaca o trecho buscado */
function Mark({ text, q }: { text: string; q: string }) {
  const i = q ? text.toLowerCase().indexOf(q.toLowerCase()) : -1;
  if (i < 0) return <>{text}</>;
  return <>{text.slice(0, i)}<mark>{text.slice(i, i + q.length)}</mark>{text.slice(i + q.length)}</>;
}

interface Props {
  openPaths: Set<string>;
  onOpen(f: { name: string; path: string; text: string }): void;
  onClose(): void;
  onError(e: unknown): void;
}

export default function ScriptPicker({ openPaths, onOpen, onClose, onError }: Props) {
  const [q, setQ] = useState("");
  const [hits, setHits] = useState<Hit[]>([]);
  const [sel, setSel] = useState(0);
  const list = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let dead = false;
    const id = setTimeout(() => {
      editorApi.scriptsSearch(q).then((h) => { if (!dead) { setHits(h); setSel(0); } }).catch(onError);
    }, q ? 120 : 0);
    return () => { dead = true; clearTimeout(id); };
  }, [q, onError]);

  useEffect(() => {
    list.current?.querySelector(".qo-item.sel")?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  const open = async (h: Hit | undefined) => {
    if (!h) return;
    try { const f = await editorApi.scriptsRead(h.name); onClose(); onOpen(f); } catch (e) { onError(e); }
  };
  const key = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") { e.preventDefault(); onClose(); }
    else if (e.key === "ArrowDown") { e.preventDefault(); setSel((i) => Math.min(hits.length - 1, i + 1)); }
    else if (e.key === "ArrowUp") { e.preventDefault(); setSel((i) => Math.max(0, i - 1)); }
    else if (e.key === "Enter") { e.preventDefault(); open(hits[sel]); }
  };
  const qt = q.trim();

  return (
    <div className="overlay qo-overlay sp-overlay" onMouseDown={onClose}>
      <div className="qo" onMouseDown={(e) => e.stopPropagation()}>
        <div className="qo-input">
          <span className="muted">{"\uf15c"}</span>
          <input autoFocus value={q} placeholder={t.spPlaceholder} spellCheck={false}
            onChange={(e) => setQ(e.target.value)} onKeyDown={key} />
        </div>
        <div className="qo-list" ref={list}>
          {hits.length === 0 && <div className="qo-empty">{qt ? t.qoNothing : t.scrEmpty}</div>}
          {hits.map((h, i) => (
            <div key={h.name} className={"qo-item sp-item" + (i === sel ? " sel" : "")}
              onMouseMove={() => setSel(i)} onClick={() => open(h)}>
              <span className="kind sp-ic">{"\uf15c"}</span>
              <span className="sp-main">
                <span className={"qo-name" + (openPaths.has(h.path) ? " sp-open" : "")}><Mark text={h.name.replace(/\.sql$/i, "")} q={qt} /></span>
                {h.line && <span className="sp-line muted"><span className="sp-ln">{h.line[0]}:</span> <Mark text={h.line[1]} q={qt} /></span>}
              </span>
              <span className="muted small sp-when">{when(h.modified)}</span>
            </div>
          ))}
        </div>
        <div className="qo-foot muted"><span>{t.spHint}</span></div>
      </div>
    </div>
  );
}
