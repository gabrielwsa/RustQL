import { memo, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { t } from "../i18n";

// Ctrl+G: busca de coluna no meio da tela.
// Estado próprio: digitar aqui não redesenha o grid (com muitas linhas isso pesava).
// - busca aproximada no nome; no texto da coluna (COLUMN_TEXT do IBM i) por trecho; letras achadas em destaque
// - campo vazio: as usadas por último primeiro

export interface JumpCol { name: string; type: string; comment?: string | null; pk?: boolean; fk?: boolean }

interface Props {
  columns: JumpCol[];
  hidden: Set<number>;
  onPick(col: number): void;
  onClose(): void;
}

const RECENT_KEY = "colJumpRecent";
const recent = (): string[] => { try { return JSON.parse(localStorage.getItem(RECENT_KEY) || "[]"); } catch { return []; } };
const remember = (name: string) =>
  localStorage.setItem(RECENT_KEY, JSON.stringify([name.toLowerCase(), ...recent().filter((x) => x !== name.toLowerCase())].slice(0, 30)));

/** casa as letras de q em ordem dentro de s; devolve as posições e uma nota (menor = melhor) */
function fuzzy(s: string, q: string): { pos: number[]; score: number } | null {
  if (!q) return { pos: [], score: 0 };
  const L = s.toLowerCase();
  const i = L.indexOf(q);
  if (i >= 0) return { pos: [...Array(q.length).keys()].map((k) => i + k), score: i === 0 ? 0 : 10 + i };
  const pos: number[] = [];
  let j = 0;
  for (let k = 0; k < L.length && j < q.length; k++) if (L[k] === q[j]) { pos.push(k); j++; }
  if (j < q.length) return null;
  // letras mais espalhadas = pior
  return { pos, score: 100 + (pos[pos.length - 1] - pos[0]) };
}

function Marked({ text, pos }: { text: string; pos: number[] }) {
  if (!pos.length) return <>{text}</>;
  const set = new Set(pos);
  return <>{[...text].map((ch, i) => (set.has(i) ? <b key={i} className="cj-hit">{ch}</b> : ch))}</>;
}

type Row = { c: JumpCol; i: number; np: number[]; cp: number[]; score: number };

function ColumnJump({ columns, hidden, onPick, onClose }: Props) {
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  const s = q.trim().toLowerCase();

  const list = useMemo<Row[]>(() => {
    if (!s) {
      const rec = recent();
      const rank = (n: string) => { const k = rec.indexOf(n.toLowerCase()); return k < 0 ? 1000 : k; };
      return columns.map((c, i) => ({ c, i, np: [], cp: [], score: rank(c.name) })).sort((a, b) => a.score - b.score || a.i - b.i);
    }
    const out: Row[] = [];
    columns.forEach((c, i) => {
      const n = fuzzy(c.name, s);
      // texto da coluna só por trecho contínuo (aproximado nele dá muito falso positivo)
      const m = c.comment ? fuzzy(c.comment, s) : null;
      const mc = m && m.score < 100 ? m : null;
      if (!n && !mc) return;
      out.push({ c, i, np: n?.pos ?? [], cp: mc?.pos ?? [], score: Math.min(n?.score ?? 999, (mc?.score ?? 999) + 50) });
    });
    return out.sort((a, b) => a.score - b.score || a.i - b.i);
  }, [columns, s]);
  const cur = Math.min(sel, list.length - 1);

  const pick = (i: number) => { remember(columns[i].name); onPick(i); };

  return createPortal(
    // portal no body: o grid tem container-type, que prenderia o overlay fixo dentro dele
    <div className="overlay col-jump-overlay" onMouseDown={onClose}>
      <div className="col-jump-box" onMouseDown={(e) => e.stopPropagation()}>
        <div className="cj-search">
          <span className="cj-ic">{"\uf002"}</span>
          <input autoFocus spellCheck={false} placeholder={t.gmGoColPh} value={q}
            onChange={(e) => { setQ(e.target.value); setSel(0); }}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === "Escape") { e.preventDefault(); onClose(); }
              else if (e.key === "ArrowDown") { e.preventDefault(); setSel(Math.min(list.length - 1, cur + 1)); }
              else if (e.key === "ArrowUp") { e.preventDefault(); setSel(Math.max(0, cur - 1)); }
              else if (e.key === "PageDown") { e.preventDefault(); setSel(Math.min(list.length - 1, cur + 10)); }
              else if (e.key === "PageUp") { e.preventDefault(); setSel(Math.max(0, cur - 10)); }
              else if (e.key === "Enter" && list.length) { e.preventDefault(); pick(list[cur].i); }
            }} />
          <span className="cj-count">{list.length}/{columns.length}</span>
        </div>
        <div className="cj-list">
          {list.map((x, k) => (
            <div key={x.i} className={"cj-item" + (k === cur ? " on" : "")}
              ref={k === cur ? (el) => el?.scrollIntoView({ block: "nearest" }) : undefined}
              onMouseEnter={() => setSel(k)} onClick={() => pick(x.i)}>
              {/* uma linha só por coluna: nome, descrição (apagada) e tipo; todas com a mesma altura */}
              {x.c.pk && <span className="cj-key pk" title="PK">{"\uf084"}</span>}
              {x.c.fk && <span className="cj-key fk" title="FK">{"\uf0c1"}</span>}
              <span className="cj-name"><Marked text={x.c.name} pos={x.np} /></span>
              <span className="cj-comment" title={x.c.comment ?? undefined}>{x.c.comment && <Marked text={x.c.comment} pos={x.cp} />}</span>
              {hidden.has(x.i) && <span className="cj-hid" title={t.gmHidden}>{"\uf070"}</span>}
              <span className="cj-type">{x.c.type.toLowerCase()}</span>
            </div>
          ))}
          {!list.length && <div className="cj-empty muted">-</div>}
        </div>
      </div>
    </div>,
    document.body,
  );
}

export default memo(ColumnJump);
