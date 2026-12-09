import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ConnectionConfig } from "../api";
import { api } from "../api";
import { entityApi, type Entity } from "../entity/api";
import { t } from "../i18n";
import { settings } from "../settings";
import Select from "./Select";
import Spinner from "./Spinner";

// Diagrama ER montado pelas chaves estrangeiras do catálogo.
// Duas entradas: uma tabela (ela + as que ela referencia + as que a referenciam) ou um
// schema inteiro (até MAX tabelas). Duplo clique numa tabela inclui as vizinhas dela.

// limite de tabelas no schema inteiro (escolhido na barra, guardado); 0 = todas
const LIMITS = [60, 150, 300, 500, 0];
const loadLimit = () => { const v = localStorage.getItem("erdLimit"); const n = v == null ? 60 : Number(v); return LIMITS.includes(n) ? n : 60; };
const W = 250;        // largura da caixa
const HEAD = 30;      // cabeçalho
const ROW = 22;       // linha de coluna
const MAX_COLS = 18;  // colunas mostradas por caixa (resto vira "+N")
const GAP_X = 120, GAP_Y = 40;
// zoom mínimo: "Caber na tela" precisa caber diagramas grandes (centenas de tabelas)
const MIN_K = 0.02;
/** N12: abaixo de 20% o arredondamento inteiro escondia a escala real (2..19%); uma casa abaixo de 10% */
const zoomLabel = (k: number) => { const p = k * 100; return `${p < 10 ? p.toFixed(1) : Math.round(p)}%`; };

interface Props {
  conn: ConnectionConfig;
  /** schema/biblioteca ([] no SQLite) */
  base: string[];
  /** tabela de partida (caminho completo); sem ela, o schema inteiro */
  focus?: string[] | null;
  isConnected: boolean;
}

type Node = { key: string; path: string[]; schema: string | null; name: string; e: Entity };
type Pos = { x: number; y: number };
type Edge = { id: string; from: string; to: string; fromCols: string[]; toCols: string[]; name: string };

const keyOf = (schema: string | null, name: string) => `${schema ?? ""}\u0000${name}`.toLowerCase();

export default function ErdView({ conn, base, focus, isConnected }: Props) {
  const [nodes, setNodes] = useState<Map<string, Node>>(new Map());
  const [pos, setPos] = useState<Map<string, Pos>>(new Map());
  const [busy, setBusy] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [keysOnly, setKeysOnly] = useState(false);
  const [hover, setHover] = useState<string | null>(null);
  const [view, setView] = useState({ x: 20, y: 20, k: 1 });
  const box = useRef<HTMLDivElement>(null);
  const loading = useRef(false);
  const stop = useRef(false);
  const [limit, setLimitS] = useState(loadLimit);
  const setLimit = (n: number) => { localStorage.setItem("erdLimit", String(n)); setLimitS(n); };
  const MAX = limit || Infinity;
  // tabelas do schema ainda não carregadas (para "carregar mais")
  const [pending, setPending] = useState<[string | null, string][]>([]);

  const pathOf = useCallback((schema: string | null, name: string) =>
    (conn.driver === "sqlite" ? ["tables", name] : [...base.slice(0, -1), schema ?? base[base.length - 1], "tables", name]), [conn.driver, base]);

  const fetchOne = async (schema: string | null, name: string): Promise<Node | null> => {
    const path = pathOf(schema, name);
    try {
      const e = await entityApi.get(conn.id, path);
      return { key: keyOf(e.schema ?? schema, e.name), path, schema: e.schema ?? schema, name: e.name, e };
    } catch {
      return null;
    }
  };

  /** inclui as tabelas ligadas a `start` (as que ela referencia e as que a referenciam) */
  const neighbors = (n: Node) => {
    const out: [string | null, string][] = [];
    for (const fk of n.e.foreign_keys) out.push([fk.ref_schema ?? n.schema, fk.ref_table]);
    for (const fk of n.e.references) out.push([fk.schema ?? n.schema, fk.table]);
    return out;
  };

  const addMany = async (list: [string | null, string][], into: Map<string, Node>, cap = MAX) => {
    let i = 0;
    stop.current = false;
    for (const [s, name] of list) {
      if (stop.current) break;
      if (into.has(keyOf(s, name))) continue;
      if (into.size >= cap) { setNote(`${t.erdCap} ${cap}`); break; }
      setBusy(`${t.erdLoading} ${name} (${++i}/${list.length})`);
      const n = await fetchOne(s, name);
      if (n) into.set(n.key, n);
    }
  };

  const load = async () => {
    if (loading.current || !isConnected) return;
    loading.current = true;
    setErr(null); setNote(null);
    const m = new Map<string, Node>();
    try {
      if (focus) {
        const root = await fetchOne(conn.driver === "sqlite" ? null : focus[0], focus[focus.length - 1]);
        if (!root) throw new Error(`${t.erdNotFound}: ${focus[focus.length - 1]}`);
        m.set(root.key, root);
        await addMany(neighbors(root), m);
      } else {
        setBusy(t.erdLoading);
        const kids = await api.children(conn.id, [...base, "tables"]);
        const tables = kids.filter((k) => k.kind === "table").map((k) => [base[0] ?? null, k.name] as [string | null, string]);
        const first = tables.slice(0, MAX);
        await addMany(first, m, Infinity);
        setPending(tables.filter(([s, n]) => !m.has(keyOf(s, n))));
      }
      fitted.current = false;
      setNodes(m);
      setPos(layout(m));
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(null);
      loading.current = false;
    }
  };

  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => { load(); }, [conn.id, base.join("\u0000"), focus?.join("\u0000"), isConnected, limit]);

  /** schema inteiro: carrega o próximo bloco (mesmo tamanho do limite) sem refazer o que já está */
  const loadMore = async (all = false) => {
    if (loading.current || !pending.length) return;
    loading.current = true;
    const m = new Map(nodes);
    const take = all || !limit ? pending : pending.slice(0, limit);
    try { await addMany(take, m, Infinity); } finally { setBusy(null); loading.current = false; }
    const loaded = new Set(m.keys());
    setPending(pending.filter(([s, n]) => !loaded.has(keyOf(s, n))));
    fitted.current = false;
    setNodes(m);
    setPos(layout(m));
  };

  /** duplo clique: traz as vizinhas desta tabela */
  const expand = async (n: Node) => {
    if (loading.current) return;
    loading.current = true;
    const m = new Map(nodes);
    try { await addMany(neighbors(n), m); } finally { setBusy(null); loading.current = false; }
    if (m.size === nodes.size) return;
    const p = new Map(pos);
    // novas caixas em coluna à direita da tabela expandida
    const at = pos.get(n.key) ?? { x: 0, y: 0 };
    let y = at.y;
    for (const [k, nn] of m) {
      if (p.has(k)) continue;
      p.set(k, { x: at.x + W + GAP_X, y });
      y += boxH(nn, keysOnly) + GAP_Y;
    }
    setNodes(m);
    setPos(p);
  };

  const edges = useMemo(() => {
    const out: Edge[] = [];
    for (const n of nodes.values()) {
      for (const fk of n.e.foreign_keys) {
        const to = keyOf(fk.ref_schema ?? n.schema, fk.ref_table);
        if (nodes.has(to)) out.push({ id: `${n.key}>${fk.name}`, from: n.key, to, fromCols: fk.columns, toCols: fk.ref_columns, name: fk.name });
      }
    }
    return out;
  }, [nodes]);

  // ---- mover caixas, arrastar o fundo, zoom ----
  const drag = (e: React.MouseEvent, key: string | null) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const x0 = e.clientX, y0 = e.clientY;
    const start = key ? pos.get(key)! : { x: view.x, y: view.y };
    document.body.classList.add("erd-dragging");
    const move = (ev: MouseEvent) => {
      const dx = ev.clientX - x0, dy = ev.clientY - y0;
      if (key) setPos((p) => new Map(p).set(key, { x: start.x + dx / view.k, y: start.y + dy / view.k }));
      else setView((v) => ({ ...v, x: start.x + dx, y: start.y + dy }));
    };
    const up = () => {
      document.body.classList.remove("erd-dragging");
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const mx = e.clientX - r.left, my = e.clientY - r.top;
      setView((v) => {
        const k = Math.min(2.5, Math.max(MIN_K, v.k * (e.deltaY < 0 ? 1.12 : 1 / 1.12)));
        // zoom em volta do ponteiro
        return { k, x: mx - ((mx - v.x) * k) / v.k, y: my - ((my - v.y) * k) / v.k };
      });
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  }, []);

  const fit = useCallback(() => {
    const el = box.current;
    if (!el || pos.size === 0) return;
    let x1 = Infinity, y1 = Infinity, x2 = -Infinity, y2 = -Infinity;
    for (const [k, p] of pos) {
      const n = nodes.get(k);
      if (!n) continue;
      x1 = Math.min(x1, p.x); y1 = Math.min(y1, p.y);
      x2 = Math.max(x2, p.x + W); y2 = Math.max(y2, p.y + boxH(n, keysOnly));
    }
    const k = Math.min(1.2, Math.max(MIN_K, Math.min((el.clientWidth - 40) / (x2 - x1), (el.clientHeight - 40) / (y2 - y1))));
    setView({ k, x: 20 - x1 * k + (el.clientWidth - 40 - (x2 - x1) * k) / 2, y: 20 - y1 * k });
  }, [pos, nodes, keysOnly]);
  // primeira montagem: cabe na tela
  const fitted = useRef(false);
  useEffect(() => { if (!fitted.current && pos.size) { fitted.current = true; requestAnimationFrame(fit); } }, [pos, fit]);

  const open = (n: Node) => {
    window.dispatchEvent(new CustomEvent("rustql:open-object", { detail: { connId: conn.id, path: n.path } }));
  };

  // colunas mostradas na caixa (chaves primeiro quando "só chaves")
  const shown = (n: Node) => {
    const fkCols = new Set(n.e.foreign_keys.flatMap((f) => f.columns));
    const cols = keysOnly ? n.e.columns.filter((c) => c.pk || fkCols.has(c.name)) : n.e.columns;
    return { cols: cols.slice(0, MAX_COLS), more: cols.length - Math.min(cols.length, MAX_COLS), fkCols };
  };
  const anchorY = (n: Node, col: string) => {
    const i = shown(n).cols.findIndex((c) => c.name === col);
    return i < 0 ? HEAD / 2 : HEAD + i * ROW + ROW / 2;
  };

  const related = hover ? new Set([hover, ...edges.flatMap((e) => (e.from === hover ? [e.to] : e.to === hover ? [e.from] : []))]) : null;

  return (
    <div className="erd">
      <div className="erd-bar">
        <span className="erd-title">{"\uf1e0"} {focus ? focus[focus.length - 1] : base[0] ?? conn.name}</span>
        <span className="muted small">{nodes.size} {t.erdTables} - {edges.length} FK</span>
        {busy && <span className="muted small"><Spinner size={11} /> {busy}</span>}
        {note && <span className="erd-note small">{"\uf071"} {note}</span>}
        {busy && <button className="small" onClick={() => { stop.current = true; }}>{"\uf04d"} {t.erdStop}</button>}
        {!focus && !busy && pending.length > 0 && (
          <span className="erd-more-bar small">
            <span className="erd-note">{"\uf071"} {t.erdShowing} {nodes.size} {t.erdOf} {nodes.size + pending.length}</span>
            {limit > 0 && <button onClick={() => loadMore()}>{"\uf067"} {t.erdLoadMore.replace("{0}", String(Math.min(limit, pending.length)))}</button>}
            <button onClick={() => loadMore(true)} title={t.erdLoadAllHint}>{t.erdLoadAll} ({pending.length})</button>
          </span>
        )}
        <span className="spacer" />
        {!focus && (
          <label className="small erd-limit" title={t.erdLimitHint}>{t.erdLimit}
            <Select value={limit} onChange={(e) => setLimit(Number(e.target.value))}>
              {LIMITS.map((n) => <option key={n} value={n}>{n || t.erdAll}</option>)}
            </Select>
          </label>
        )}
        <label className="check small"><input type="checkbox" checked={keysOnly} onChange={(e) => setKeysOnly(e.target.checked)} /> {t.erdKeysOnly}</label>
        <button className="icon" title={t.erdZoomOut} onClick={() => setView((v) => ({ ...v, k: Math.max(MIN_K, v.k / 1.2) }))}>{"\uf010"}</button>
        <span className="muted small erd-zoom" title={`${(view.k * 100).toFixed(2)}%`}>{zoomLabel(view.k)}</span>
        <button className="icon" title={t.erdZoomIn} onClick={() => setView((v) => ({ ...v, k: Math.min(2.5, v.k * 1.2) }))}>{"\uf00e"}</button>
        <button title={t.erdFit} onClick={fit}>{"\uf065"} {t.erdFit}</button>
        <button title={t.erdRelayout} onClick={() => { fitted.current = false; setPos(layout(nodes)); }}>{"\uf0e8"} {t.erdRelayout}</button>
        <button className="icon" title={t.refresh} onClick={() => { fitted.current = false; load(); }}>{"\uf021"}</button>
      </div>
      {err && <div className="df-err">{err}</div>}
      {!isConnected && <div className="df-closed"><span>{t.dataConnClosed.replace("{0}", conn.name)}</span></div>}
      <div className="erd-canvas" ref={box} onMouseDown={(e) => drag(e, null)}>
        <div className="erd-world" style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.k})` }}>
          <svg className="erd-lines" width="1" height="1">
            <defs>
              <marker id="erd-one" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="9" markerHeight="9" orient="auto-start-reverse">
                <path d="M 0 0 L 10 5 L 0 10 z" className="erd-arrow" />
              </marker>
            </defs>
            {edges.map((ed) => {
              const a = nodes.get(ed.from)!, b = nodes.get(ed.to)!;
              const pa = pos.get(ed.from), pb = pos.get(ed.to);
              if (!pa || !pb) return null;
              const ya = pa.y + anchorY(a, ed.fromCols[0]), yb = pb.y + anchorY(b, ed.toCols[0]);
              let d: string;
              if (ed.from === ed.to) {
                const x = pa.x + W;
                d = `M ${x} ${ya} C ${x + 60} ${ya}, ${x + 60} ${yb}, ${x} ${yb}`;
              } else if (pb.x > pa.x + W + 20) {
                const x1 = pa.x + W, x2 = pb.x, c = Math.max(40, (x2 - x1) / 2);
                d = `M ${x1} ${ya} C ${x1 + c} ${ya}, ${x2 - c} ${yb}, ${x2} ${yb}`;
              } else if (pa.x > pb.x + W + 20) {
                const x1 = pa.x, x2 = pb.x + W, c = Math.max(40, (x1 - x2) / 2);
                d = `M ${x1} ${ya} C ${x1 - c} ${ya}, ${x2 + c} ${yb}, ${x2} ${yb}`;
              } else {
                // uma em cima da outra: sai e entra pela direita
                const x1 = pa.x + W, x2 = pb.x + W, c = 50 + Math.abs(x1 - x2);
                d = `M ${x1} ${ya} C ${x1 + c} ${ya}, ${x2 + c} ${yb}, ${x2} ${yb}`;
              }
              const on = !related || (related.has(ed.from) && related.has(ed.to) && (ed.from === hover || ed.to === hover));
              return (
                <path key={ed.id} d={d} className={"erd-edge" + (on ? "" : " dim") + (hover && on ? " hot" : "")} markerEnd="url(#erd-one)">
                  <title>{`${ed.name}\n${a.name}(${ed.fromCols.join(", ")}) -> ${b.name}(${ed.toCols.join(", ")})`}</title>
                </path>
              );
            })}
          </svg>
          {[...nodes.values()].map((n) => {
            const p = pos.get(n.key);
            if (!p) return null;
            const { cols, more, fkCols } = shown(n);
            const dim = related && !related.has(n.key);
            const isFocus = focus && n.name.toLowerCase() === focus[focus.length - 1].toLowerCase();
            return (
              <div key={n.key} className={"erd-box" + (dim ? " dim" : "") + (isFocus ? " focus" : "")}
                style={{ left: p.x, top: p.y, width: W }}
                onMouseEnter={() => setHover(n.key)} onMouseLeave={() => setHover(null)}
                onMouseDown={(e) => e.stopPropagation()}>
                <div className="erd-head" onMouseDown={(e) => drag(e, n.key)} onDoubleClick={() => expand(n)}
                  title={`${n.schema ? n.schema + "." : ""}${n.name}\n${t.erdHeadHint}`}>
                  <span className="erd-ic">{"\uf0ce"}</span>
                  <span className="erd-name">{n.name}</span>
                  <button className="icon erd-open" title={settings().tableClick === "entity" ? t.navOpen : t.viewData}
                    onMouseDown={(e) => e.stopPropagation()} onClick={() => open(n)}>{"\uf08e"}</button>
                </div>
                {cols.map((c) => (
                  <div key={c.name} className={"erd-col" + (c.pk ? " pk" : "") + (fkCols.has(c.name) ? " fk" : "")} title={`${c.name} ${c.data_type}${c.nullable ? "" : " NOT NULL"}`}>
                    <span className="erd-key">{c.pk ? "\uf084" : fkCols.has(c.name) ? "\uf0c1" : ""}</span>
                    <span className="erd-cname">{c.name}</span>
                    <span className="erd-type">{c.data_type.toLowerCase()}</span>
                  </div>
                ))}
                {more > 0 && <div className="erd-more muted">+{more} {t.erdMoreCols}</div>}
              </div>
            );
          })}
        </div>
        {!busy && !err && nodes.size > 0 && edges.length === 0 && <div className="erd-empty muted">{t.erdNoFk}</div>}
      </div>
    </div>
  );
}

function boxH(n: Node, keysOnly: boolean) {
  const fk = new Set(n.e.foreign_keys.flatMap((f) => f.columns));
  const cols = keysOnly ? n.e.columns.filter((c) => c.pk || fk.has(c.name)).length : n.e.columns.length;
  return HEAD + Math.min(cols, MAX_COLS) * ROW + (cols > MAX_COLS ? ROW : 0) + 4;
}

/** Camadas pela direção das FKs: quem referencia fica à esquerda, quem é referenciado à
 *  direita (setas sempre para a direita). Ordem dentro da coluna pela média das vizinhas
 *  (menos cruzamentos). Tabelas sem ligação numa grade embaixo. */
function layout(nodes: Map<string, Node>): Map<string, Pos> {
  const out = new Map<string, string[]>(), inc = new Map<string, string[]>();
  for (const k of nodes.keys()) { out.set(k, []); inc.set(k, []); }
  for (const n of nodes.values()) {
    for (const fk of n.e.foreign_keys) {
      const to = keyOf(fk.ref_schema ?? n.schema, fk.ref_table);
      if (to !== n.key && nodes.has(to)) { out.get(n.key)!.push(to); inc.get(to)!.push(n.key); }
    }
  }
  // nível = maior caminho até uma tabela que não referencia ninguém (ciclos cortados)
  const rank = new Map<string, number>();
  const visiting = new Set<string>();
  const rankOf = (k: string): number => {
    if (rank.has(k)) return rank.get(k)!;
    if (visiting.has(k)) return 0;
    visiting.add(k);
    const r = out.get(k)!.reduce((m, t) => Math.max(m, rankOf(t) + 1), 0);
    visiting.delete(k);
    rank.set(k, r);
    return r;
  };
  const linked = [...nodes.keys()].filter((k) => out.get(k)!.length || inc.get(k)!.length);
  const loose = [...nodes.keys()].filter((k) => !out.get(k)!.length && !inc.get(k)!.length);
  linked.forEach(rankOf);
  const maxR = Math.max(0, ...linked.map((k) => rank.get(k)!));
  // colunas: maior nível à esquerda
  const cols: string[][] = Array.from({ length: maxR + 1 }, () => []);
  for (const k of linked) cols[maxR - rank.get(k)!].push(k);
  cols.forEach((c) => c.sort());
  // varreduras de baricentro (ida e volta) para reduzir cruzamentos
  const idx = new Map<string, number>();
  const reindex = () => cols.forEach((c) => c.forEach((k, i) => idx.set(k, i)));
  reindex();
  for (let pass = 0; pass < 4; pass++) {
    const order = pass % 2 === 0 ? cols.map((_, i) => i) : cols.map((_, i) => cols.length - 1 - i);
    for (const ci of order) {
      const bc = (k: string) => {
        const nb = [...out.get(k)!, ...inc.get(k)!].filter((x) => idx.has(x));
        return nb.length ? nb.reduce((s, x) => s + idx.get(x)!, 0) / nb.length : idx.get(k)!;
      };
      cols[ci].sort((a, b) => bc(a) - bc(b));
      reindex();
    }
  }
  const pos = new Map<string, Pos>();
  // nível com muitas tabelas (esquema estrela) vira grade: quebra em subcolunas na
  // altura de um diagrama ~16:10 com a área de todas as caixas
  const h = (k: string) => boxH(nodes.get(k)!, false) + GAP_Y;
  const area = linked.reduce((s, k) => s + (W + GAP_X) * h(k), 0);
  const maxH = Math.max(...linked.map(h), 0);
  const capH = Math.max(maxH, Math.sqrt(area / 1.6));
  // altura de cada nível já quebrado: nível de uma subcoluna fica centrado nela
  const split = cols.map((c) => {
    const sub: string[][] = [[]];
    let y = 0;
    for (const k of c) {
      if (y > 0 && y + h(k) > capH) { sub.push([]); y = 0; }
      sub[sub.length - 1].push(k);
      y += h(k);
    }
    return sub;
  });
  const fullH = Math.max(0, ...split.flat().map((s) => s.reduce((t, k) => t + h(k), 0)));
  let bottom = 0, x = 0, levels = 0;
  for (const sub of split) {
    if (!sub[0].length) continue;
    sub.forEach((s, si) => {
      const colH = s.reduce((t, k) => t + h(k), 0);
      let y = sub.length === 1 ? Math.max(0, (fullH - colH) / 2) : 0;
      for (const k of s) {
        pos.set(k, { x: x + si * (W + GAP_X / 2), y });
        y += h(k);
      }
      bottom = Math.max(bottom, y);
    });
    x += sub.length * (W + GAP_X / 2) + GAP_X / 2;
    levels += sub.length;
  }
  // soltas: grade embaixo, na largura do diagrama (mínimo 4 colunas)
  const per = Math.max(4, levels);
  let rowY = linked.length ? bottom + GAP_Y : 0, rowH = 0;
  loose.sort().forEach((k, i) => {
    if (i > 0 && i % per === 0) { rowY += rowH + GAP_Y; rowH = 0; }
    pos.set(k, { x: (i % per) * (W + GAP_X / 2), y: rowY });
    rowH = Math.max(rowH, boxH(nodes.get(k)!, false));
  });
  return pos;
}
