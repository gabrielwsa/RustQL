import type { ResultFk } from "../grid/edit";
import { friendlyError } from "../errors";
import { toast } from "./Toast";
import VirtualKeyDialog from "../grid/VirtualKeyDialog";
import { clampPageSize, save, settings, subscribe } from "../settings";
import { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { TabIdContext } from "../tabctx";
import { api, DriverKind, QueryResult, Value } from "../api";
import { t, pl } from "../i18n";
import { cellText, CopyFormat, formatRows, isQuerySql, plain, searchText, sourceTable } from "../grid/format";
import {
  buildView, FilterOp, inRects, norm, parseTsv, readClipboard, Rect, selectionAxes, Sort, SortDir, ValueFilter, writeClipboard,
} from "../grid/view";
import {
  CellValue, EditMeta, editApi, type NeedKey, EditStatement, exprSql, isUuidType, loadEditMeta, newUuid, parseInput, RowChange, sameTyped,
  scriptText, shown, temporalExpr, TRUNC_RE,
} from "../grid/edit";
import { condition, filterLabel, likeable } from "../grid/sqlfilter";
import CtxMenu, { justClosedBy, MenuEntry } from "../grid/CtxMenu";
import { ask, confirmWriteFilter, policyCheck } from "./Confirm";
import { policyOf } from "../profiles";
import { flashKey, keyHint, match, matchArea, useKeymap, withKey } from "../keymap";
import Spinner from "./Spinner";
import { setGridPending } from "../Update";
import RecordView from "./RecordView";
import ValuePanel, { type VpEdit } from "./ValuePanel";
import ColumnJump from "./ColumnJump";
import GridExport from "./GridExport";
import "../grid/grid.css";

// altura da linha acompanha a fonte do grid (configurações)
function useRowHeight() {
  const [h, setH] = useState(() => Math.round(settings().gridFont * 1.8));
  useEffect(() => subscribe((x) => setH(Math.round(x.gridFont * 1.8))), []);
  return h;
}
const OVERSCAN = 20;

interface Props {
  r: QueryResult;
  busy: boolean;
  onFetchMore(): void;
  onFetchAll(): void;
  /** instrução que gerou o resultado: Contar linhas, nome do INSERT, exportar tudo */
  sql?: string;
  /** conexão aberta onde a instrução rodou */
  connId?: string | null;
  dialect?: DriverKind | null;
  /** aba de dados: ordenação no servidor (ORDER BY); sem isso ordena no cliente */
  onServerSort?(column: string, dir: SortDir | null): void;
  /** aba de dados: condição SQL somada ao WHERE; null = remove filtros e ordenação */
  onServerFilter?(cond: string | null): void;
  /** ORDER BY atual da aba de dados (indicador no cabeçalho) */
  serverSort?: { name: string; dir: SortDir } | null;
  /** aba de dados com WHERE ou ORDER BY */
  serverFiltered?: boolean;
  /** F5: roda de novo (aba de dados: com o filtro; editor: a mesma instrução) */
  onRefresh?(): void;
  /** editor SQL: mostra a instrução resumida no começo da barra */
  showSql?: boolean;
  /** erro de quem é dono do grid (aba de dados: filtro, +linhas): na faixa de baixo */
  extError?: string | null;
  onClearExtError?(): void;
}

/** duração legível: 23 ms, 1,4 s, 50,9 s, 2 min 5 s */
export function fmtMs(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  if (ms < 60000) return `${(ms / 1000).toLocaleString(undefined, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} s`;
  return `${Math.floor(ms / 60000)} min ${Math.round((ms % 60000) / 1000)} s`;
}

/** instrução numa linha só, sem comentários, para o resumo da barra */
function sqlSummary(sql: string): string {
  return sql.replace(/--[^\n]*/g, " ").replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\s+/g, " ").trim();
}

type Cell = { r: number; c: number };
type Menu = { x: number; y: number } & ({ kind: "cell"; cell: Cell } | { kind: "head"; col: number });
const PLAIN = { shiftKey: false, ctrlKey: false, metaKey: false };
const NULLV: Value = { t: "null" };
/** texto de LOB cortado pelo driver: não dá para editar sem perder o resto */
const isTrunc = (v: CellValue | null | undefined) => v?.t === "text" && TRUNC_RE.test(v.v);

/** valores novos por linha original: linha -> coluna -> valor */
type Edits = Record<number, Record<number, CellValue>>;
/** linha adicionada; undefined = valor padrão do banco (fica fora do INSERT).
 *  after = linha original depois da qual aparece (-1 = topo, null = fim) */
interface NewRow { id: number; after: number | null; vals: (CellValue | undefined)[] }
/** posição na grade: linha original ou linha nova */
type Slot = { ri: number } | { nr: NewRow; ni: number };
let seq = 0;
const newId = () => Date.now() * 1000 + (seq++ % 1000);

const COPY_AS: { f: CopyFormat; label: string }[] = [
  { f: "csv", label: "CSV" }, { f: "tsv", label: "TSV" }, { f: "sql", label: "SQL INSERT" },
  { f: "json", label: "JSON" }, { f: "markdown", label: "Markdown" },
];

// só desenha as linhas visíveis: aguenta dezenas de milhares sem travar
const PAGE_SIZES = [50, 100, 200, 500, 1000, 5000];
/** Buscar tudo acima disto (ou sem total conhecido) pede confirmação: memória do webview */
const FETCH_ALL_WARN = 200_000;

/** linhas por busca: digitável (Enter/sair aplica), com sugestões */
function PageSize({ onApply }: { onApply?(): void }) {
  const [n, setN] = useState(() => settings().pageSize);
  const [txt, setTxt] = useState(String(n));
  useEffect(() => subscribe((x) => { setN(x.pageSize); setTxt(String(x.pageSize)); }), []);
  /** `true`: o tamanho mudou */
  const commit = () => {
    // N5: só inteiro positivo; 0, negativo ou lixo voltam ao valor anterior
    const v = /^\d+$/.test(txt.trim()) ? Number(txt.trim()) : 0;
    if (!v || v < 1) { setTxt(String(n)); return false; }
    const c = clampPageSize(v);
    setTxt(String(c));
    if (c === n) return false;
    save({ ...settings(), pageSize: c });
    return true;
  };
  return (
    <label className="page-size" title={t.setPageSizeHint}>
      {t.setPageSize}
      <input value={txt} inputMode="numeric" list="dbv-page-sizes" spellCheck={false}
        onChange={(e) => setTxt(e.target.value.replace(/[^\d-]/g, ""))}
        onFocus={(e) => e.currentTarget.select()}
        onBlur={commit}
        onKeyDown={(e) => {
          // Enter com tamanho novo: recarrega já com ele
          if (e.key === "Enter") { e.preventDefault(); const ch = commit(); e.currentTarget.blur(); if (ch) onApply?.(); }
          else if (e.key === "Escape") { setTxt(String(n)); e.currentTarget.blur(); }
          e.stopPropagation();
        }} />
      <datalist id="dbv-page-sizes">{PAGE_SIZES.map((v) => <option key={v} value={v} />)}</datalist>
    </label>
  );
}

/** canvas reaproveitado para medir texto */
let canvas: HTMLCanvasElement | undefined;

/** ícone pelo tipo da coluna */
function typeIcon(type: string): string {
  const x = type.toLowerCase();
  if (/bool|bit\b/.test(x)) return "\uf205";
  if (/uuid|uniqueidentifier/.test(x)) return "\uf084";
  if (/json|xml/.test(x)) return "\uf121";
  if (/timestamp|datetime|date/.test(x)) return "\uf073";
  if (/time/.test(x)) return "\uf017";
  if (/int|dec|num|float|double|real|money|serial/.test(x)) return "\uf292";
  if (/blob|binary|bytea|image|graphic/.test(x)) return "\uf15b";
  return "\uf031";
}
/** largura do texto na fonte do grid (cache) */
const textW = (() => {
  const cache = new Map<string, number>();
  return (s: string, font: string) => {
    const k = font + "\u0000" + s;
    let w = cache.get(k);
    if (w == null) {
      const ctx = (canvas ??= document.createElement("canvas")).getContext("2d");
      if (!ctx) return s.length * 8;
      ctx.font = font;
      w = ctx.measureText(s).width;
      cache.set(k, w);
    }
    return w;
  };
})();

// largura e ordem das colunas por conexão + tabela (localStorage), pelo nome da coluna
const LAYOUT_KEY = "gridLayout";
type ColLayout = { w?: Record<string, number>; order?: string[]; pinned?: string[]; hidden?: string[] };
function loadLayout(key: string | null): ColLayout {
  if (!key) return {};
  try { return (JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "{}") as Record<string, ColLayout>)[key] ?? {}; } catch { return {}; }
}
function saveLayout(key: string | null, patch: ColLayout) {
  if (!key) return;
  let all: Record<string, ColLayout> = {};
  try { all = JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "{}"); } catch { /* novo */ }
  all[key] = { ...all[key], ...patch };
  try { localStorage.setItem(LAYOUT_KEY, JSON.stringify(all)); } catch { /* cheio */ }
}

export default function ResultGrid(props: Props) {
  const { r: base, busy, onFetchMore, onFetchAll, sql, connId, dialect, onServerSort, onServerFilter, serverSort, serverFiltered, onRefresh } = props;
  useKeymap(); // dicas dos menus seguem os atalhos configurados
  const ROW_H = useRowHeight();
  const wrap = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const [top, setTop] = useState(0);
  const [height, setHeight] = useState(400);
  const [quick, setQuick] = useState("");
  const [filters, setFilters] = useState<ValueFilter[]>([]);
  const [sort, setSort] = useState<Sort | null>(null);
  const [rects, setRects] = useState<Rect[]>([]);
  const [anchor, setAnchor] = useState<Cell | null>(null);
  const [active, setActive] = useState<Cell | null>(null);
  const [record, setRecord] = useState(false);
  const [showValue, setShowValue] = useState(false);
  const [menu, setMenu] = useState<Menu | null>(null);
  const [jump, setJump] = useState<{ x: number; y: number; q: string } | null>(null);
  const [hidden, setHidden] = useState<Set<number>>(() => new Set());
  const [widths, setWidths] = useState<Record<number, number>>({});
  const [askTable, setAskTable] = useState<string | null>(null);
  const [count, setCount] = useState<{ busy: boolean; text: string; err: boolean; n?: number } | null>(null);
  const toolsRef = useRef<HTMLDivElement>(null);
  const measureRef = useRef<HTMLSpanElement>(null);
  const [fit, setFit] = useState(99);
  const [moreMenu, setMoreMenu] = useState<{ x: number; y: number } | null>(null);
  const [rowMenuAt, setRowMenuAt] = useState<{ x: number; y: number } | null>(null);
  const [exporting, setExporting] = useState(false);
  const [note, setNote] = useState<{ text: string; err: boolean } | null>(null);
  const dragging = useRef(false);
  // edição inline
  const [over, setOver] = useState<QueryResult | null>(null); // resultado relido depois de salvar
  const r = over ?? base;
  const [meta, setMeta] = useState<EditMeta | null>(null);
  // chaves estrangeiras da tabela de origem (mesmo em resultado só leitura)
  const [fks, setFks] = useState<ResultFk[]>([]);
  const fkOf = (c: number) => fks.find((f) => f.cols.includes(c));
  const fkCols = useMemo(() => new Set(fks.flatMap((f) => f.cols)), [fks]);
  const [roHint, setRoHint] = useState<string | null>(null);
  // tabela sem chave: pede o ID virtual ao tentar editar
  const [needKey, setNeedKey] = useState<NeedKey | null>(null);
  const [vkOpen, setVkOpen] = useState(false);
  const [vkRev, setVkRev] = useState(0);
  const [edits, setEdits] = useState<Edits>({});
  const [deleted, setDeleted] = useState<Set<number>>(() => new Set());
  const [added, setAdded] = useState<NewRow[]>([]);
  const [editing, setEditing] = useState<{ cell: Cell; text: string; also?: Cell[] } | null>(null);
  const [saving, setSaving] = useState(false);
  const [script, setScript] = useState<string | null>(null);
  // estado atual da célula em edição (o blur pode chegar depois do Enter/Escape)
  const editRef = useRef(editing);
  editRef.current = editing;
  // rascunho do painel de valor (gravado antes de salvar)
  const vpFlush = useRef<(() => boolean) | null>(null);
  // linha nova a selecionar quando aparecer na grade
  const focusNew = useRef<number | null>(null);

  const server = !!onServerSort;
  const layoutKey = useMemo(() => { const tb = sql ? sourceTable(sql) : null; return tb && connId ? `${connId}|${tb}` : null; }, [sql, connId]);
  const [order, setOrder] = useState<string[] | null>(null);
  // colunas fixadas à esquerda (por nome no layout guardado; aqui por índice)
  const [pinned, setPinned] = useState<Set<number>>(() => new Set());
  const ncols = r.columns.length;
  const colKey = r.columns.map((c) => c.name).join("\u0001");

  // outras colunas: zera ordenação, filtros e colunas ocultas; o mesmo resultado ampliado (buscar mais) mantém
  useEffect(() => {
    setSort(null); setFilters([]); setQuick(""); setHidden(new Set());
    const lay = loadLayout(layoutKey);
    const w: Record<number, number> = {};
    r.columns.forEach((c, i) => { const v = lay.w?.[c.name]; if (v) w[i] = v; });
    setWidths(w);
    setOrder(lay.order ?? null);
    const idx = (names?: string[]) => new Set((names ?? []).map((n) => r.columns.findIndex((c) => c.name === n)).filter((i) => i >= 0));
    setPinned(idx(lay.pinned));
    const hid = idx(lay.hidden);
    if (hid.size < r.columns.length) setHidden(hid);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [colKey]);
  useEffect(() => { setCount(null); setNote(null); }, [sql, colKey]);
  useEffect(() => { setOver(null); }, [base]);
  // resultado novo: mudanças pendentes não valem mais
  useEffect(() => { setEdits({}); setDeleted(new Set()); setAdded([]); setEditing(null); }, [r]);

  const table = useMemo(() => (sql && sourceTable(sql)) || null, [sql]);
  const queryOk = !!(sql && connId && isQuerySql(sql));

  // pode editar? tabela única com chave (lida pelo editor de entidade)
  useEffect(() => {
    let dead = false;
    setMeta(null);
    setRoHint(null);
    setNeedKey(null);
    setFks([]);
    if (!sql || !connId || !table || ncols === 0) return;
    loadEditMeta(connId, sql, table, colKey.split("\u0001"))
      .then((m) => {
        if (dead) return;
        setFks(m.fks ?? []);
        if ("ro" in m) { setRoHint(m.ro); setNeedKey(m.needKey ?? null); } else setMeta(m);
      })
      .catch(() => { if (!dead) setRoHint(t.geRoTable); });
    return () => { dead = true; };
  }, [connId, sql, table, colKey, ncols, vkRev]);
  /** sem meta: tabela sem chave abre a escolha do ID virtual; senão avisa o motivo */
  const roBlock = (fallback?: string) => {
    if (needKey) setVkOpen(true);
    else if (roHint || fallback) flash(roHint ?? fallback!);
  };

  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    // aba em segundo plano (display: none) mede 0: mantém a altura de antes, senão ao voltar
    // o grid desenha só as linhas de folga (~20) e completa um quadro depois (pisca)
    const ro = new ResizeObserver(() => { if (el.clientHeight > 0) setHeight(el.clientHeight); });
    ro.observe(el);
    return () => ro.disconnect();
  }, [record, ncols]);

  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    window.addEventListener("mousedown", close);
    window.addEventListener("blur", close);
    return () => { window.removeEventListener("mousedown", close); window.removeEventListener("blur", close); };
  }, [menu]);

  useEffect(() => {
    const up = () => { dragging.current = false; };
    window.addEventListener("mouseup", up);
    return () => window.removeEventListener("mouseup", up);
  }, []);

  // na aba de dados a ordem vem do ORDER BY (servidor)
  const baseView = useMemo(() => buildView(r.rows, "", filters, server ? null : sort), [r.rows, filters, sort, server]);
  // filtro rápido: espera ~250 ms sem digitar e filtra em pedaços (1 milhão de linhas leva
  // segundos); texto novo cancela o filtro em andamento. Enquanto roda: "filtrando..."
  const quickNorm = quick.trim().toLowerCase();
  const [quickQ, setQuickQ] = useState("");
  useEffect(() => {
    const h = setTimeout(() => setQuickQ(quickNorm), quickNorm ? 250 : 0);
    return () => clearTimeout(h);
  }, [quickNorm]);
  const [qv, setQv] = useState<{ base: number[]; q: string; idx: number[] } | null>(null);
  const lastQv = useRef(qv);
  useLayoutEffect(() => {
    if (!quickQ) { lastQv.current = null; setQv(null); return; }
    const rows = r.rows, q = quickQ, b = baseView;
    // texto que só cresceu sobre o mesmo resultado: filtra só o que já tinha passado
    const prev = lastQv.current;
    const src = prev && prev.base === b && q.includes(prev.q) ? prev.idx : b;
    let stop = false, i = 0, h = 0;
    const out: number[] = [];
    const step = () => {
      if (stop) return;
      const t0 = performance.now();
      while (i < src.length) {
        const k = src[i++];
        if (rows[k].some((v) => searchText(v).toLowerCase().includes(q))) out.push(k);
        if ((i & 1023) === 0 && performance.now() - t0 > 12) break;
      }
      if (i < src.length) { h = window.setTimeout(step, 0); return; }
      const res = { base: b, q, idx: out };
      lastQv.current = res;
      setQv(res);
    };
    step();
    return () => { stop = true; clearTimeout(h); };
  }, [quickQ, baseView, r.rows]);
  // enquanto filtra mostra o resultado anterior (mesmas linhas) ou tudo
  const view = !quickQ || !quickNorm ? baseView : qv && qv.base === baseView ? qv.idx : baseView;
  const filtering = !!quickNorm && (quickQ !== quickNorm || !qv || qv.base !== baseView || qv.q !== quickQ);
  const filtered = view.length !== r.rows.length;

  // linhas originais da visão com as novas intercaladas
  const layout = useMemo(() => {
    const out: Slot[] = [];
    const inView = new Set(view);
    const byAfter = new Map<number, number[]>();
    const head: number[] = [], tail: number[] = [];
    added.forEach((a, i) => {
      if (a.after === -1) head.push(i);
      else if (a.after == null || !inView.has(a.after)) tail.push(i);
      else byAfter.set(a.after, [...(byAfter.get(a.after) ?? []), i]);
    });
    const push = (i: number) => out.push({ nr: added[i], ni: i });
    head.forEach(push);
    for (const ri of view) { out.push({ ri }); byAfter.get(ri)?.forEach(push); }
    tail.forEach(push);
    return out;
  }, [view, added]);
  const nRows = layout.length;
  const visCols = useMemo(() => {
    const all = r.columns.map((_, i) => i).filter((i) => !hidden.has(i));
    const pos = (i: number) => { const k = order ? order.indexOf(r.columns[i].name) : -1; return k < 0 ? (order?.length ?? 0) + i : k; };
    // fixadas primeiro, cada grupo na ordem escolhida
    return all.sort((a, b) => (pinned.has(b) ? 1 : 0) - (pinned.has(a) ? 1 : 0) || pos(a) - pos(b));
  }, [r.columns, hidden, order, pinned]);
  const lastPin = useMemo(() => { const p = visCols.filter((c) => pinned.has(c)); return p.length ? p[p.length - 1] : -1; }, [visCols, pinned]);
  const numericCols = useMemo(() => new Set(r.columns.flatMap((c, i) => (/numeric|decimal|^dec\b|number|money|zoned|packed/i.test(c.type_name) ? [i] : []))), [r.columns]);
  const temporalCols = useMemo(() => new Set(r.columns.flatMap((c, i) => (/date|time/i.test(c.type_name) ? [i] : []))), [r.columns]);
  // distância de cada fixada até a esquerda, medida no cabeçalho
  const [pinLeft, setPinLeft] = useState<Record<number, number>>({});
  useLayoutEffect(() => {
    const el = wrap.current;
    const next: Record<number, number> = {};
    if (el && pinned.size) {
      let x = (el.querySelector("thead th.rownum") as HTMLElement | null)?.getBoundingClientRect().width ?? 0;
      for (const c of visCols) {
        if (!pinned.has(c)) break;
        next[c] = Math.floor(x); // arredonda para baixo: sem fresta de 1px por onde o conteúdo vaza
        x += (el.querySelector(`thead th[data-c="${c}"]`) as HTMLElement | null)?.getBoundingClientRect().width ?? widths[c] ?? 100;
      }
    }
    setPinLeft((p) => (JSON.stringify(p) === JSON.stringify(next) ? p : next));
  });
  const togglePin = (cols: number[]) => {
    const on = !cols.every((c) => pinned.has(c));
    const n = new Set(pinned);
    cols.forEach((c) => (on ? n.add(c) : n.delete(c)));
    setPinned(n);
    saveLayout(layoutKey, { pinned: [...n].map((i) => r.columns[i].name) });
  };

  // índices da seleção são da visão: visão nova, seleção nova
  useEffect(() => { setRects([]); setAnchor(null); setActive(null); setMenu(null); setEditing(null); }, [view]);

  // erro: faixa acima do rodapé; aviso comum: toast que some sozinho
  // rolagem infinita (Configurações > Comportamento): perto do fim busca mais uma página
  // resultado que já pediu a próxima página: um pedido por página. Pelo objeto, não pelo
  // nº de linhas: Recarregar volta para as mesmas 200 linhas e travava a rolagem
  const lastAuto = useRef<unknown>(null);
  const nearEnd = (el: HTMLElement) => {
    if (!settings().infiniteScroll || !base.has_more || busy || pending > 0 || props.extError) return;
    if (el.clientHeight === 0) return; // aba em segundo plano
    if (el.scrollTop + el.clientHeight < el.scrollHeight - ROW_H * 10) return;
    if (lastAuto.current === base) return;
    lastAuto.current = base;
    void fetchMore();
  };
  // a página não enche a tela (sem barra de rolagem): busca a próxima também
  useEffect(() => {
    const el = wrap.current;
    // aba escondida (display:none) tem altura 0: não conta como "não enche a tela"
    if (el && el.clientHeight > 0 && el.scrollHeight <= el.clientHeight + 2) nearEnd(el);
  });
  const flash = (text: string, err = false) => { if (err) { setNote({ text: friendlyError(text), err }); setErrOpen(false); } else toast(text); };
  const [errOpen, setErrOpen] = useState(false);

  /** valor exibido: o editado, senão o original */
  const valueAt = (vr: number, c: number): CellValue | undefined => {
    const s = layout[vr];
    if (!s) return undefined;
    if ("ri" in s) return edits[s.ri]?.[c] ?? r.rows[s.ri][c];
    return s.nr.vals[c];
  };
  /** valor original do banco (linha nova: null) */
  const origAt = (vr: number, c: number): Value | null => {
    const s = layout[vr];
    return s && "ri" in s ? r.rows[s.ri][c] : null;
  };
  const shownAt = (vr: number, c: number): Value => { const v = valueAt(vr, c); return v ? shown(v, dialect) : NULLV; };
  const rowAt = (vr: number): Value[] => r.columns.map((_, c) => shownAt(vr, c));

  const pending = Object.keys(edits).filter((k) => !deleted.has(Number(k))).length + deleted.size + added.length;
  // aviso antes de reiniciar para atualizar
  const pendKey = useMemo(() => Symbol("grid"), []);
  const tabId = useContext(TabIdContext);
  // informa sempre que renderiza com mudança (barato): resiste a hot-reload e troca de aba
  useEffect(() => { setGridPending(pendKey, pending, tabId); });
  useEffect(() => () => setGridPending(pendKey, 0), [pendKey]);
  useEffect(() => () => setGridPending(pendKey, 0), [pendKey]);

  /** colunas visíveis tocadas pela seleção (ou a ativa) */
  const selCols = (): number[] => {
    const cols = rects.length ? selectionAxes(rects).cols : active ? [active.c] : [];
    return cols.filter((c) => c < ncols && !hidden.has(c));
  };
  /** linhas tocadas pela seleção (ou a ativa) */
  const selRows = (): number[] => {
    const rows = rects.length ? selectionAxes(rects).rows : active ? [active.r] : [];
    return rows.filter((vr) => vr < nRows);
  };
  /** células selecionadas (colunas visíveis) ou a ativa */
  const targetCells = (): Cell[] => {
    const out: Cell[] = [];
    if (rects.length) {
      const seen = new Set<string>();
      for (const x of rects) {
        for (let vr = x.r0; vr <= Math.min(x.r1, nRows - 1); vr++) {
          for (let c = x.c0; c <= x.c1; c++) {
            if (hidden.has(c) || seen.has(`${vr},${c}`)) continue;
            seen.add(`${vr},${c}`);
            out.push({ r: vr, c });
          }
        }
      }
    } else if (active && active.r < nRows) out.push(active);
    return out;
  };

  const selected = (): { names: string[]; rows: Value[][] } | null => {
    if (rects.length === 0) return null;
    const cols = selCols();
    return { names: cols.map((c) => r.columns[c].name), rows: selRows().map((vr) => cols.map((c) => shownAt(vr, c))) };
  };

  const copy = async (fmt: CopyFormat, header = false, tableName?: string) => {
    const s = selected();
    if (!s) return;
    if (fmt === "sql" && !tableName) {
      if (table) tableName = table;
      else { setAskTable("tabela"); return; }
    }
    try {
      await writeClipboard(formatRows(fmt, s.names, s.rows, { dialect, table: tableName, header }));
      flash(`${t.gridCopied}: ${s.rows.length} ${pl(s.rows.length, t.rows, t.rows1)}`);
    } catch {
      flash(t.gridCopyFail, true);
    }
  };

  /** recortar: copia e deixa as células (que aceitam NULL) como NULL */
  const cut = async () => {
    if (!meta) { await copy("tsv"); roBlock(); return; }
    await copy("tsv");
    setNullSelected();
  };

  const copyText = async (text: string) => {
    if (!text) return;
    try { await writeClipboard(text); flash(t.gridCopied); } catch { flash(t.gridCopyFail, true); }
  };
  const copyColNames = () => copyText(selCols().map((c) => r.columns[c].name).join(", "));
  const copyRowNums = () => copyText(selRows().flatMap((vr) => { const s = layout[vr]; return "ri" in s ? [String(s.ri + 1)] : []; }).join("\n"));

  const selectAll = () => {
    if (nRows === 0 || ncols === 0) return;
    setRects([{ r0: 0, c0: 0, r1: nRows - 1, c1: ncols - 1 }]);
    if (!active) { setActive({ r: 0, c: visCols[0] ?? 0 }); setAnchor({ r: 0, c: visCols[0] ?? 0 }); }
  };

  const pick = (cell: Cell, e: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }, wholeRow = false) => {
    const rect = (a: Cell, b: Cell) => (wholeRow ? { ...norm(a, b), c0: 0, c1: ncols - 1 } : norm(a, b));
    if (e.shiftKey && anchor) {
      setRects((rs) => [...rs.slice(0, -1), rect(anchor, cell)]);
    } else if (e.ctrlKey || e.metaKey) {
      setRects((rs) => [...rs, rect(cell, cell)]);
      setAnchor(cell);
    } else {
      setRects([rect(cell, cell)]);
      setAnchor(cell);
    }
    setActive(cell);
  };

  /** clique no cabeçalho: coluna inteira (Ctrl soma, Shift intervalo) */
  const pickCol = (c: number, e: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }) => {
    if (nRows === 0) return;
    const rect = (a: number, b: number): Rect => ({ r0: 0, r1: nRows - 1, c0: Math.min(a, b), c1: Math.max(a, b) });
    if (e.shiftKey && anchor) setRects((rs) => [...rs.slice(0, -1), rect(anchor.c, c)]);
    else if (e.ctrlKey || e.metaKey) { setRects((rs) => [...rs, rect(c, c)]); setAnchor({ r: 0, c }); }
    else { setRects([rect(c, c)]); setAnchor({ r: 0, c }); }
    setActive({ r: active ? Math.min(active.r, nRows - 1) : 0, c });
  };
  const colSelected = (c: number) => nRows > 0 && rects.some((x) => x.r0 === 0 && x.r1 >= nRows - 1 && c >= x.c0 && c <= x.c1);

  const cellOf = (el: EventTarget): Cell | null => {
    const td = (el as HTMLElement).closest?.("td[data-c]") as HTMLElement | null;
    const tr = td?.parentElement as HTMLElement | null;
    if (!td || !tr?.dataset.r) return null;
    return { r: Number(tr.dataset.r), c: Number(td.dataset.c) };
  };

  // ---- edição ----

  const isDeleted = (vr: number) => { const s = layout[vr]; return !!s && "ri" in s && deleted.has(s.ri); };
  // coluna gerada pelo banco (IDENTITY ALWAYS, calculada): só leitura
  const editableCol = (c: number) => !!meta?.colNames[c] && !meta?.cols[c]?.generated;

  /** `typed`: tecla digitada sobre a célula substitui o conteúdo (como no DBeaver) */
  const startEdit = (cell: Cell, typed?: string) => {
    if (!meta) { roBlock(); return; }
    if (cell.r >= nRows || isDeleted(cell.r) || !editableCol(cell.c)) return;
    const v = valueAt(cell.r, cell.c);
    if (v?.t === "bytes") { flash(t.geBinNoEdit); return; }
    if (isTrunc(v)) { flash(t.vpTruncNoEdit); return; }
    // várias células selecionadas (incluindo esta): o valor digitado vai para todas
    const sel = targetCells();
    const also = sel.length > 1 && sel.some((x) => x.r === cell.r && x.c === cell.c)
      ? sel.filter((x) => !(x.r === cell.r && x.c === cell.c) && !isDeleted(x.r) && editableCol(x.c) && valueAt(x.r, x.c)?.t !== "bytes" && !isTrunc(valueAt(x.r, x.c)))
      : undefined;
    setEditing({ cell, also, text: typed ?? (v && v.t !== "default" && v.t !== "expr" ? plain(v) ?? "" : "") });
  };

  /** grava vários valores de uma vez; undefined = volta ao original (linha nova: padrão) */
  const setMany = (list: { cell: Cell; v: CellValue | undefined }[]) => {
    if (!meta) return;
    const orig: [number, number, CellValue | undefined][] = [];
    const news = new Map<number, [number, CellValue | undefined][]>();
    for (const { cell, v } of list) {
      if (!editableCol(cell.c) || isDeleted(cell.r)) continue;
      const s = layout[cell.r];
      if (!s) continue;
      if ("ri" in s) orig.push([s.ri, cell.c, v]);
      else news.set(s.nr.id, [...(news.get(s.nr.id) ?? []), [cell.c, v]]);
    }
    if (orig.length) {
      setEdits((es) => {
        const next = { ...es };
        for (const [ri, c, v] of orig) {
          const row = { ...(next[ri] ?? {}) };
          if (v === undefined || sameTyped(r.rows[ri][c], v)) delete row[c];
          else row[c] = v;
          if (Object.keys(row).length) next[ri] = row;
          else delete next[ri];
        }
        return next;
      });
    }
    if (news.size) {
      setAdded((as) => as.map((a) => {
        const ch = news.get(a.id);
        if (!ch) return a;
        const vals = [...a.vals];
        for (const [c, v] of ch) vals[c] = v;
        return { ...a, vals };
      }));
    }
  };

  const commitEdit = (move?: [number, number]) => {
    const ed = editRef.current;
    if (!ed) return;
    editRef.current = null;
    const { cell, text, also } = ed;
    setMany([cell, ...(also ?? [])].map((x) => ({ cell: x, v: parseInput(text, r.columns[x.c].type_name, origAt(x.r, x.c)) })));
    setEditing(null);
    if (move && !also?.length) {
      const next = { r: Math.min(nRows - 1, Math.max(0, cell.r + move[0])), c: stepCol(cell.c, move[1]) };
      pick(next, PLAIN);
      scrollTo(next.r, next.c);
    }
    requestAnimationFrame(() => wrap.current?.focus());
  };

  /** próxima coluna visível na direção d */
  const stepCol = (c: number, d: number) => {
    if (d === 0 || visCols.length === 0) return c;
    let p = visCols.indexOf(c);
    if (p < 0) p = Math.max(0, visCols.findIndex((x) => x > c) - (d > 0 ? 1 : 0));
    return visCols[Math.min(visCols.length - 1, Math.max(0, p + d))];
  };

  const isNewRow = (vr: number) => { const s = layout[vr]; return !!s && "nr" in s; };
  const nullable = (c: number) => meta?.cols[c]?.nullable !== false;

  const setNullSelected = () => setMany(targetCells().filter((c) => nullable(c.c)).map((cell) => ({ cell, v: NULLV })));
  // linha nova: padrão = fora do INSERT; linha existente: SET col = DEFAULT
  const setDefaultSelected = () => setMany(targetCells().map((cell) => ({ cell, v: isNewRow(cell.r) ? undefined : { t: "default" } })));
  const setNowSelected = () => setMany(targetCells().flatMap((cell) => {
    const e = temporalExpr(r.columns[cell.c].type_name);
    return e ? [{ cell, v: { t: "expr", v: e } as CellValue }] : [];
  }));
  const isUuidCol = (c: number) => isUuidType(r.columns[c].type_name, meta?.cols[c]?.data_type);
  const setUuidSelected = () => setMany(targetCells().filter((c) => isUuidCol(c.c)).map((cell) => ({ cell, v: { t: "text", v: newUuid() } })));
  const copyFromRow = (d: number) => {
    const list = targetCells().flatMap((cell) => {
      const src = cell.r + d;
      if (src < 0 || src >= nRows) return [];
      const v = valueAt(src, cell.c);
      return v === undefined && !isNewRow(cell.r) ? [] : [{ cell, v }];
    });
    setMany(list);
  };
  const undoCells = () => setMany(targetCells().map((cell) => ({ cell, v: undefined })));
  const cellDirty = (cell: Cell) => {
    const s = layout[cell.r];
    if (!s) return false;
    return "ri" in s ? !!edits[s.ri] && cell.c in edits[s.ri] : s.nr.vals[cell.c] !== undefined;
  };

  /** Ctrl+V: TSV da área de transferência nas células; um valor só preenche toda a seleção */
  const paste = async () => {
    if (!meta) { roBlock(t.geRoTable); return; }
    let text: string;
    try { text = await readClipboard(); } catch { flash(t.gmPasteFail, true); return; }
    const data = parseTsv(text ?? "");
    if (data.length === 0) { flash(t.gmPasteEmpty); return; }
    const conv = (s: string, c: number, vr: number): CellValue =>
      s === "" && nullable(c) ? NULLV : parseInput(s, r.columns[c].type_name, vr >= 0 ? origAt(vr, c) : null);
    // binário só aceita NULL
    const okCol = (c: number, vr: number) => editableCol(c) && (vr < 0 || (origAt(vr, c)?.t !== "bytes" && !isTrunc(origAt(vr, c))));
    const list: { cell: Cell; v: CellValue }[] = [];
    const targets = targetCells();
    let extraN = 0;
    if (data.length === 1 && data[0].length === 1 && targets.length > 1) {
      for (const cell of targets) if (okCol(cell.c, cell.r)) list.push({ cell, v: conv(data[0][0], cell.c, cell.r) });
    } else {
      const start = rects.length
        ? { r: Math.min(...rects.map((x) => x.r0)), c: Math.min(...rects.map((x) => x.c0)) }
        : active ?? { r: 0, c: visCols[0] ?? 0 };
      let p0 = visCols.indexOf(start.c);
      if (p0 < 0) p0 = Math.max(0, visCols.findIndex((c) => c > start.c));
      const extra: (CellValue | undefined)[][] = [];
      data.forEach((line, i) => {
        const vr = start.r + i;
        if (vr < nRows) {
          line.forEach((s, j) => { const c = visCols[p0 + j]; if (c != null && okCol(c, vr)) list.push({ cell: { r: vr, c }, v: conv(s, c, vr) }); });
        } else {
          // passou do fim: vira linha nova
          const vals: (CellValue | undefined)[] = r.columns.map(() => undefined);
          line.forEach((s, j) => { const c = visCols[p0 + j]; if (c != null && okCol(c, -1)) vals[c] = conv(s, c, -1); });
          extra.push(vals);
        }
      });
      if (extra.length) setAdded((as) => [...as, ...extra.map((vals) => ({ id: newId(), after: null, vals }))]);
      extraN = extra.length;
    }
    setMany(list);
    flash(`${list.length} ${t.gmPasted}${extraN ? `, +${extraN} ${t.rows}` : ""}`);
  };

  /** nova linha depois da ativa (before: antes dela) */
  const addRow = (before = false) => {
    if (!meta) return;
    const s = active ? layout[active.r] : undefined;
    let after: number | null = null;
    let at: number | null = null; // posição no array de novas (null = fim)
    if (s && "ri" in s) {
      if (!before) after = s.ri;
      else { const p = view.indexOf(s.ri); after = p > 0 ? view[p - 1] : -1; }
    } else if (s) {
      after = s.nr.after;
      at = before ? s.ni : s.ni + 1;
    }
    const nr: NewRow = { id: newId(), after, vals: r.columns.map(() => undefined) };
    focusNew.current = nr.id;
    setAdded((as) => (at == null ? [...as, nr] : [...as.slice(0, at), nr, ...as.slice(at)]));
  };

  const duplicateRows = () => {
    if (!meta) return;
    const rows = selRows().map((vr) => {
      const s = layout[vr];
      return { after: "ri" in s ? s.ri : s.nr.after, vals: r.columns.map((_, c) => (editableCol(c) ? valueAt(vr, c) : undefined)) };
    });
    if (rows.length === 0) return;
    const news = rows.map((x) => ({ id: newId(), ...x }));
    focusNew.current = news[news.length - 1].id;
    setAdded((as) => [...as, ...news]);
  };

  // linha nova apareceu: seleciona e rola até ela
  useEffect(() => {
    const id = focusNew.current;
    if (id == null) return;
    const vr = layout.findIndex((s) => "nr" in s && s.nr.id === id);
    if (vr < 0) return;
    focusNew.current = null;
    // coluna gerada (IDENTITY) não se digita: vai para a primeira que aceita valor
    const c0 = active && editableCol(active.c) ? active.c : (visCols.find(editableCol) ?? visCols[0] ?? 0);
    pick({ r: vr, c: c0 }, PLAIN);
    scrollTo(vr, c0);
    wrap.current?.focus();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layout]);

  const deleteRows = () => {
    if (!meta) return;
    const slots = selRows().map((vr) => layout[vr]);
    const origs = slots.flatMap((s) => ("ri" in s ? [s.ri] : []));
    const news = new Set(slots.flatMap((s) => ("nr" in s ? [s.nr.id] : [])));
    if (origs.length) setDeleted((d) => { const n = new Set(d); origs.forEach((ri) => n.add(ri)); return n; });
    if (news.size) { setAdded((as) => as.filter((a) => !news.has(a.id))); setRects([]); setActive(null); }
  };

  const undoRows = () => {
    const slots = selRows().map((vr) => layout[vr]);
    const origs = slots.flatMap((s) => ("ri" in s ? [s.ri] : []));
    const news = new Set(slots.flatMap((s) => ("nr" in s ? [s.nr.id] : [])));
    setDeleted((d) => { const n = new Set(d); origs.forEach((ri) => n.delete(ri)); return n; });
    setEdits((es) => { const n = { ...es }; origs.forEach((ri) => delete n[ri]); return n; });
    if (news.size) { setAdded((as) => as.filter((a) => !news.has(a.id))); setRects([]); setActive(null); }
  };

  const discard = () => { setEdits({}); setDeleted(new Set()); setAdded([]); setEditing(null); setNote(null); };

  const changes = (m: EditMeta): RowChange[] => {
    const key = (ri: number): [string, Value][] => m.keyIdx.map((c) => [m.colNames[c]!, r.rows[ri][c]]);
    const out: RowChange[] = [];
    for (const ri of deleted) out.push({ op: "delete", key: key(ri) });
    for (const [k, row] of Object.entries(edits)) {
      const ri = Number(k);
      if (deleted.has(ri)) continue;
      const set = Object.entries(row).filter(([c]) => !m.cols[Number(c)]?.generated).map(([c, v]) => [m.colNames[Number(c)]!, v] as [string, CellValue]);
      if (set.length) out.push({ op: "update", key: key(ri), set });
    }
    for (const a of added) {
      // coluna gerada (IDENTITY ALWAYS...) fica de fora: o banco preenche
      out.push({ op: "insert", values: a.vals.flatMap((v, c) => (v && m.colNames[c] && !m.cols[c]?.generated ? [[m.colNames[c]!, v] as [string, CellValue]] : [])) });
    }
    return out;
  };

  const statements = async (): Promise<EditStatement[] | null> => {
    if (!meta) return null;
    try {
      return await editApi.script({ dialect: meta.conn.driver, table: meta.table, system_naming: meta.systemNaming, changes: changes(meta) });
    } catch (e) {
      flash(String(e), true);
      return null;
    }
  };

  const showScript = async () => {
    const s = await statements();
    if (s) setScript(scriptText(s));
  };

  const saveChanges = async () => {
    // rascunho aberto no painel de valor: grava na célula e salva no próximo ciclo
    if (vpFlush.current?.()) {
      setTimeout(() => saveRef.current(), 0);
      return;
    }
    if (editRef.current) {
      // grava a célula aberta primeiro; salva no próximo ciclo, já com ela
      commitEdit();
      setTimeout(() => saveRef.current(), 0);
      return;
    }
    if (!meta || !connId || !sql || pending === 0 || saving) return;
    const s = await statements();
    if (!s) return;
    if (!(await policyCheck(meta.conn, `${t.geProdAsk} (${pending})`))) return;
    setSaving(true);
    // o que mudou, para piscar em verde depois de reler: chave final das linhas alteradas
    const keyStr = (vals: (CellValue | undefined)[]) => JSON.stringify(meta.keyIdx.map((c) => vals[c] ?? null));
    const touched = new Map<string, Set<number>>();
    for (const [k, row] of Object.entries(edits)) {
      const ri = Number(k);
      if (deleted.has(ri)) continue;
      const vals: (CellValue | undefined)[] = r.rows[ri].slice();
      for (const [c, v] of Object.entries(row)) vals[Number(c)] = v;
      touched.set(keyStr(vals), new Set(Object.keys(row).map(Number)));
    }
    const oldKeys = new Set(r.rows.map((row) => keyStr(row)));
    const nDeleted = deleted.size;
    try {
      let rep;
      try {
        rep = await editApi.apply(connId, s);
      } catch (e) {
        // IBM i: tabela sem journal não entra em transação (SQL7008); só grava sem se o usuário aceitar
        if (!/7008|journal/i.test(String(e)) || !(await ask(t.geNoJournalAsk, true))) throw e;
        rep = await editApi.apply(connId, s, true);
      }
      discard();
      toast(`${rep.applied} ${pl(rep.applied, t.geSaved, t.geSaved1)}${nDeleted ? ` - ${nDeleted} ${t.geDeletedN}` : ""}${rep.in_user_tx ? ` (${t.geInUserTx})` : rep.transactional ? "" : ` (${t.trWasNoTx})`}`, rep.in_user_tx ? 6000 : undefined);
      // relê a consulta para mostrar o que ficou no banco
      try {
        if (!(await writeOk(sql))) return;
        const fresh = await api.execute(connId, sql, r.has_more ? Math.max(r.rows.length, 200) : null);
        setOver(fresh);
        const fl = new Map<number, Set<number> | "row">();
        fresh.rows.forEach((row, i) => {
          const k = keyStr(row);
          const t0 = touched.get(k);
          if (t0) fl.set(i, t0);
          else if (!oldKeys.has(k)) fl.set(i, "row"); // linha nova
        });
        if (fl.size) flashSaved(fl);
      } catch (e) {
        flash(String(e), true);
      }
    } catch (e) {
      flash(String(e), true);
    } finally {
      setSaving(false);
    }
  };

  // células gravadas piscam em verde (forte, depois fraco, depois some)
  const [saved, setSaved] = useState<{ map: Map<number, Set<number> | "row">; step: number } | null>(null);
  const flashSaved = (map: Map<number, Set<number> | "row">) => {
    setSaved({ map, step: 1 });
    setTimeout(() => setSaved((s) => (s && s.map === map ? { map, step: 2 } : s)), 450);
    setTimeout(() => setSaved((s) => (s && s.map === map ? null : s)), 1100);
  };

  // Ctrl+S com o foco no grid (ou na aba de dados) grava as mudanças; antes do Ctrl+S do editor de SQL
  const saveRef = useRef(saveChanges);
  saveRef.current = saveChanges;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!match(e, "grid.save")) return;
      const scope = box.current?.closest(".data-tab") ?? box.current;
      if (!scope?.contains(document.activeElement) || (document.activeElement as HTMLElement)?.closest(".overlay")) return;
      e.preventDefault();
      e.stopPropagation();
      flashKey("grid.save", box.current);
      saveRef.current();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  // ---- ordenação, filtro e colunas ----

  /** recarregar no servidor perde as mudanças pendentes: pergunta antes */
  const guarded = (fn: () => void) => {
    if (pending === 0) { fn(); return; }
    ask(t.gmPendingAsk, true).then((ok) => { if (ok) fn(); });
  };

  const sortOf = (c: number): SortDir | null => {
    if (server) return serverSort && serverSort.name.toLowerCase() === r.columns[c].name.toLowerCase() ? serverSort.dir : null;
    return sort?.col === c ? sort.dir : null;
  };
  const setSortDir = (c: number, dir: SortDir | null) => {
    if (server) guarded(() => onServerSort!(r.columns[c].name, dir));
    else setSort(dir ? { col: c, dir } : null);
  };
  const cycleSort = (c: number) => { const d = sortOf(c); setSortDir(c, d == null ? "asc" : d === "asc" ? "desc" : null); };
  const anySort = server ? !!serverSort : !!sort;

  const applyFilter = (c: number, op: FilterOp, v: Value) => {
    if (server) guarded(() => onServerFilter?.(condition(dialect, r.columns[c], op, v)));
    else setFilters((fs) => [...fs.filter((f) => f.col !== c), { col: c, op, value: v }]);
  };
  const clearAll = () => {
    setQuick("");
    if (server) guarded(() => onServerFilter?.(null));
    else { setFilters([]); setSort(null); }
  };
  const anyFilter = server ? !!serverFiltered || !!quick : filters.length > 0 || !!quick || !!sort;

  // colunas escondidas ficam guardadas por tabela
  const hidRef = useRef(false);
  useEffect(() => {
    if (!hidRef.current) { hidRef.current = true; return; }
    saveLayout(layoutKey, { hidden: [...hidden].map((i) => r.columns[i]?.name).filter(Boolean) as string[] });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hidden]);
  const hideCols = (cols: number[]) => {
    setHidden((h) => {
      const n = new Set(h);
      cols.forEach((c) => n.add(c));
      // pelo menos uma coluna fica à vista
      if (n.size >= ncols) return h;
      return n;
    });
  };
  const hideEmpty = () => {
    const empty = r.columns.map((_, c) => c).filter((c) => !hidden.has(c) && nRows > 0
      && view.every((ri) => r.rows[ri][c].t === "null") && added.every((a) => a.vals[c] === undefined));
    if (empty.length === 0) { flash(t.gmNoEmpty); return; }
    hideCols(empty);
  };

  // largura inicial fixa por coluna (cabeçalho + primeiras linhas, com folga): não "pula" ao rolar
  useEffect(() => {
    const tbl = wrap.current?.querySelector("table");
    const ctx = (canvas ??= document.createElement("canvas")).getContext("2d");
    if (!tbl || !ctx) return;
    const cs = getComputedStyle(tbl);
    ctx.font = `${cs.fontSize} ${cs.fontFamily}`;
    const lim = Math.min(r.rows.length, 300);
    setWidths((w) => {
      let next: Record<number, number> | null = null;
      r.columns.forEach((col, c) => {
        if (w[c]) return; // já medida ou ajustada pelo usuário
        // cabeçalho, "[padrão]" das linhas novas e os valores
        // nome do cabeçalho em negrito: mede em negrito para caber inteiro
        const base = ctx.font;
        ctx.font = `700 ${base}`;
        const nameW = ctx.measureText(col.name).width;
        ctx.font = base;
        // N16: espaço também para o tipo (jsonb, text[]...): sem ele, coluna de nome e
        // valores curtos nunca mostrava o rótulo (mesma conta do cabeçalho, abaixo)
        const typeW = col.type_name ? ctx.measureText(col.type_name).width * 0.86 + 72 : 80;
        let max = Math.max(nameW + Math.max(80, typeW), ctx.measureText(t.geDefault).width + 28);
        for (let ri = 0; ri < lim; ri++) max = Math.max(max, ctx.measureText(cellText(r.rows[ri][c])).width + 28);
        (next ??= { ...w })[c] = Math.ceil(Math.min(420, Math.max(60, max)));
      });
      return next ?? w;
    });
  }, [r, colKey]);
  // FKs chegam depois da largura inicial: abre espaço para o selo FK (uma vez por coluna)
  const fkBumped = useRef(new Set<number>());
  useEffect(() => { fkBumped.current = new Set(); }, [colKey]);
  useEffect(() => {
    const saved = loadLayout(layoutKey).w ?? {};
    const add = [...fkCols].filter((c) => !fkBumped.current.has(c) && !saved[r.columns[c]?.name]);
    if (!add.length) return;
    add.forEach((c) => fkBumped.current.add(c));
    setWidths((w) => { const n = { ...w }; for (const c of add) if (n[c]) n[c] = Math.min(460, n[c] + 36); return n; });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fkCols, widths]);

  // arrastar a borda direita do cabeçalho muda a largura; duplo clique ajusta ao conteúdo
  const startColResize = (e: React.MouseEvent, c: number) => {
    e.preventDefault();
    e.stopPropagation();
    const th = (e.currentTarget as HTMLElement).parentElement as HTMLElement;
    const x0 = e.clientX, w0 = th.getBoundingClientRect().width;
    document.body.classList.add("resizing");
    const move = (ev: MouseEvent) => setWidths((w) => ({ ...w, [c]: Math.max(40, Math.round(w0 + ev.clientX - x0)) }));
    const up = () => {
      document.body.classList.remove("resizing");
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      setWidths((w) => { persistWidths(w); return w; });
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };
  const persistWidths = (w: Record<number, number>) =>
    saveLayout(layoutKey, { w: Object.fromEntries(Object.entries(w).map(([i, v]) => [r.columns[Number(i)]?.name, v]).filter(([n]) => n)) });

  /** largura pelo maior texto da coluna (até 5000 linhas) */
  const fitCols = (cols: number[]) => {
    const tbl = wrap.current?.querySelector("table");
    if (!tbl) return;
    const cs = getComputedStyle(tbl);
    const ctx = (canvas ??= document.createElement("canvas")).getContext("2d");
    if (!ctx) return;
    ctx.font = `${cs.fontSize} ${cs.fontFamily}`;
    const lim = Math.min(nRows, 5000);
    setWidths((w) => {
      const next = { ...w };
      for (const c of cols) {
        let max = ctx.measureText(r.columns[c].name).width + 22 + (fkCols.has(c) ? 30 : 0); // + botão de ordenar
        let longest = "";
        for (let vr = 0; vr < lim; vr++) {
          const v = valueAt(vr, c);
          const s = v === undefined ? t.geDefault : v.t === "default" ? t.geDefault : v.t === "expr" ? exprSql(dialect, v.v) : cellText(v);
          if (s.length > longest.length) longest = s;
        }
        max = Math.max(max, ctx.measureText(longest).width);
        next[c] = Math.min(1200, Math.ceil(max + 18));
      }
      persistWidths(next);
      return next;
    });
  };

  /** abre a tabela referenciada pela FK da célula, filtrada pelo valor da linha */
  const openForeign = (cell: Cell | null = active) => {
    if (!cell || !connId) return;
    const fk = fkOf(cell.c);
    if (!fk) { flash(t.fkNone); return; }
    const conds: string[] = [];
    for (let k = 0; k < fk.cols.length; k++) {
      const v = valueAt(cell.r, fk.cols[k]);
      if (!v || v.t === "null" || v.t === "default" || v.t === "expr") { flash(t.fkNull); return; }
      conds.push(condition(dialect, { name: fk.refCols[k], type_name: r.columns[fk.cols[k]].type_name }, "eq", v as Value));
    }
    window.dispatchEvent(new CustomEvent("rustql:open-data", { detail: { connId, path: fk.refPath, where: conds.join(" AND ") } }));
  };

  /** Ctrl+G: busca de coluna (no meio da tela) */
  const openJump = () => {
    const b = wrap.current?.getBoundingClientRect();
    setMenu(null);
    setJump({ x: (b?.left ?? 100) + 40, y: (b?.top ?? 100) + 26, q: "" });
   
  };

  // Ctrl+G: dados de cada coluna (texto da coluna vem do catálogo quando a tabela é conhecida)
  const jumpCols = useMemo(() => !jump ? [] : r.columns.map((c, i) => {
    return { name: c.name, type: c.type_name, comment: meta?.cols[i]?.comment ?? null, pk: !!meta?.keyIdx.includes(i), fk: fkCols.has(i) };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }), [jump != null, r.columns, meta, fkCols]);

  const goToColumn = (c: number) => {
    setJump(null);
    setHidden((h) => { if (!h.has(c)) return h; const n = new Set(h); n.delete(c); return n; });
    pickCol(c, PLAIN);
    requestAnimationFrame(() => {
      const el = wrap.current;
      const th = el?.querySelector(`th[data-c="${c}"]`) as HTMLElement | null;
      const rn = el?.querySelector("th.rownum") as HTMLElement | null;
      if (!el || !th) return;
      const left = th.offsetLeft - (rn?.offsetWidth ?? 0);
      if (left < el.scrollLeft || th.offsetLeft + th.offsetWidth > el.scrollLeft + el.clientWidth) el.scrollLeft = Math.max(0, left - 20);
      el.focus();
    });
  };

  // ---- mouse e teclado ----

  const onBodyDown = (e: React.MouseEvent) => {
    if ((e.target as HTMLElement).tagName === "INPUT") return;
    if (editing) commitEdit();
    const rowTd = (e.target as HTMLElement).closest?.("td.rownum") as HTMLElement | null;
    if (rowTd) {
      const vr = Number((rowTd.parentElement as HTMLElement).dataset.r);
      if (e.button === 0) { wrap.current?.focus(); pick({ r: vr, c: visCols[0] ?? 0 }, e, true); }
      return;
    }
    const cell = cellOf(e.target);
    if (!cell) return;
    if (e.button === 2) {
      if (!inRects(rects, cell.r, cell.c)) pick(cell, PLAIN);
      else setActive(cell);
      return;
    }
    // Ctrl+clique em célula de chave estrangeira, ou clique no elo da direita: abre a
    // tabela referenciada
    const td = (e.target as HTMLElement).closest?.("td") as HTMLElement | null;
    const onLink = !!td && td.classList.contains("fk") && !td.classList.contains("null") && !td.classList.contains("def")
      && td.getBoundingClientRect().right - e.clientX < 24;
    if (e.button === 0 && !e.shiftKey && fkOf(cell.c) && (onLink || e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      pick(cell, PLAIN);
      openForeign(cell);
      return;
    }
    if (e.button !== 0) return;
    e.preventDefault();
    wrap.current?.focus();
    pick(cell, e);
    dragging.current = !e.shiftKey;
  };

  // arrastar com o botão apertado estende a seleção
  const onBodyOver = (e: React.MouseEvent) => {
    if (!dragging.current || !anchor) return;
    const cell = cellOf(e.target);
    if (!cell) return;
    setRects((rs) => [...rs.slice(0, -1), norm(anchor, cell)]);
    setActive(cell);
  };

  const onDouble = (e: React.MouseEvent) => {
    const cell = cellOf(e.target);
    if (cell && (e.target as HTMLElement).tagName !== "INPUT") startEdit(cell);
  };

  const onContext = (e: React.MouseEvent) => {
    const cell = cellOf(e.target);
    if (!cell) return;
    e.preventDefault();
    setJump(null);
    setMenu({ kind: "cell", x: e.clientX, y: e.clientY, cell });
  };

  const headCol = (e: React.MouseEvent) => {
    const th = (e.target as HTMLElement).closest?.("th[data-c]") as HTMLElement | null;
    return th ? Number(th.dataset.c) : null;
  };
  const onHeadDown = (e: React.MouseEvent) => {
    const c = headCol(e);
    if (c == null) return;
    if (editing) commitEdit();
    e.preventDefault();
    wrap.current?.focus();
    if (e.button === 0) { pickCol(c, e); startColDrag(e, c); }
    else if (e.button === 2 && !colSelected(c)) pickCol(c, PLAIN);
  };

  // arrastar o cabeçalho muda a ordem das colunas (guardada por tabela). Como nas abas, a
  // coluna troca de lugar ao vivo ao passar da metade da vizinha; grava ao soltar.
  const startColDrag = (e: React.MouseEvent, c: number) => {
    if (e.shiftKey || e.ctrlKey || e.metaKey) return;
    const x0 = e.clientX;
    let on = false, moved: string[] | null = null;
    // coluna arrastada fica apagada com contorno tracejado (como a aba ao arrastar)
    const grid = wrap.current;
    const mark = document.createElement("style");
    mark.textContent = `.col-drag-src th[data-c="${c}"], .col-drag-src td[data-c="${c}"] { opacity: 0.45; }
      .col-drag-src th[data-c="${c}"] { outline: 1px dashed var(--accent); outline-offset: -1px; }`;
    const ths = () => [...(grid?.querySelectorAll<HTMLElement>("thead th[data-c]") ?? [])];
    const move = (ev: MouseEvent) => {
      if (!on && Math.abs(ev.clientX - x0) < 6) return;
      if (!on) {
        on = true;
        document.body.classList.add("col-dragging");
        document.head.appendChild(mark);
        grid?.classList.add("col-drag-src");
      }
      // perto das bordas: rola o grid para continuar arrastando
      if (grid) {
        const g = grid.getBoundingClientRect();
        if (ev.clientX < g.left + 30) grid.scrollLeft -= 16;
        else if (ev.clientX > g.right - 30) grid.scrollLeft += 16;
      }
      const list = ths();
      const cur = list.map((th) => Number(th.dataset.c));
      const from = cur.indexOf(c);
      const over = list.findIndex((th) => { const b = th.getBoundingClientRect(); return ev.clientX >= b.left && ev.clientX < b.right; });
      if (from < 0 || over < 0 || over === from) return;
      // só troca depois de passar da metade da coluna alvo (evita ficar pulando)
      const b = list[over].getBoundingClientRect(), mid = b.left + b.width / 2;
      if ((over > from && ev.clientX < mid) || (over < from && ev.clientX > mid)) return;
      cur.splice(from, 1);
      cur.splice(over, 0, c);
      // ocultas ficam no fim, na ordem original
      moved = [...cur, ...r.columns.map((_, i) => i).filter((i) => !cur.includes(i))].map((i) => r.columns[i].name);
      setOrder(moved);
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      mark.remove();
      grid?.classList.remove("col-drag-src");
      document.body.classList.remove("col-dragging");
      if (moved) saveLayout(layoutKey, { order: moved });
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };
  const onHeadContext = (e: React.MouseEvent) => {
    const c = headCol(e);
    e.preventDefault();
    if (c == null) return;
    setJump(null);
    setMenu({ kind: "head", x: e.clientX, y: e.clientY, col: c });
  };

  /** rola o mínimo para a célula (linha e coluna) ficar inteira à vista */
  const scrollTo = (vr: number, col?: number) => {
    const el = wrap.current;
    if (!el) return;
    const thead = el.querySelector("thead") as HTMLElement | null;
    const head = thead?.offsetHeight ?? ROW_H; // cabeçalho fixo cobre o topo
    const y = vr * ROW_H;
    if (y < el.scrollTop) el.scrollTop = y;
    else if (y + ROW_H > el.scrollTop + el.clientHeight - head) el.scrollTop = y + ROW_H - el.clientHeight + head;
    if (col == null) return;
    const th = el.querySelector(`th[data-c="${col}"]`) as HTMLElement | null;
    if (!th) return;
    const rn = el.querySelector("th.rownum") as HTMLElement | null;
    // nº da linha só cobre a esquerda se for fixo
    const fixed = rn && getComputedStyle(rn).position === "sticky" ? rn.offsetWidth : 0;
    // posição dentro do conteúdo rolável (offsetLeft depende do offsetParent)
    const wr = el.getBoundingClientRect(), tr = th.getBoundingClientRect();
    const left = tr.left - wr.left - el.clientLeft + el.scrollLeft, right = left + tr.width;
    // coluna maior que a área: mostra o começo dela
    if (left - fixed < el.scrollLeft || right - left > el.clientWidth - fixed) el.scrollLeft = Math.max(0, left - fixed);
    else if (right > el.scrollLeft + el.clientWidth) el.scrollLeft = right - el.clientWidth;
  };

  const refresh = () => { if (onRefresh && !busy) guarded(onRefresh); };
  // Buscar tudo: total desconhecido ou grande pode estourar a memória do app; pergunta antes
  const fetchAll = async () => {
    const n = count?.n;
    if (n == null || n > FETCH_ALL_WARN) {
      const msg = n == null ? t.gridFetchAllUnknown
        : t.gridFetchAllMany.replace("{0}", n.toLocaleString()).replace("{1}", Math.ceil((n * Math.max(1, ncols) * 220) / 1048576).toLocaleString());
      if (!(await ask(msg))) return;
    }
    onFetchAll();
  };
  // N5: +N linhas que passa do limite do Buscar tudo pede a mesma confirmação (uma vez, ao cruzar)
  const fetchMore = async () => {
    const have = r.rows.length, after = have + settings().pageSize;
    if (have <= FETCH_ALL_WARN && after > FETCH_ALL_WARN) {
      const msg = t.gridFetchAllMany.replace("{0}", after.toLocaleString()).replace("{1}", Math.ceil((after * Math.max(1, ncols) * 220) / 1048576).toLocaleString());
      if (!(await ask(msg))) return;
    }
    onFetchMore();
  };

  const onKey = (e: React.KeyboardEvent) => {
    const tag = (e.target as HTMLElement).tagName;
    if (tag === "TEXTAREA" || tag === "INPUT" || tag === "SELECT") return;
    if ((e.target as HTMLElement).closest(".value-panel")) return;
    const ctrl = e.ctrlKey || e.metaKey;
    const id = matchArea(e, "grid");
    // ação do grid: não sobe para a aba/editor
    const run = (f: () => void) => { e.preventDefault(); e.stopPropagation(); if (id) flashKey(id, e.target); f(); };
    if (id === "grid.selectAll") return run(selectAll);
    if (id === "grid.goToColumn" && !record) return run(openJump);
    if (id === "grid.openForeign") return run(() => openForeign());
    if (id === "grid.copy") return run(() => copy("tsv"));
    if (id === "grid.cut" && !record) return run(cut);
    if (id === "grid.copyHeader") return run(() => copy("tsv", true));
    if (id === "grid.paste" && !record) return run(paste);
    if (id === "grid.record") return run(() => setRecord((x) => !x));
    if (id === "grid.refresh" && onRefresh) return run(refresh);
    if (e.key === "Escape") {
      if (menu) { setMenu(null); return; }
      // célula alterada selecionada: Esc desfaz a mudança dela (só dela)
      const dirty = record ? [] : targetCells().filter(cellDirty);
      if (dirty.length) run(() => setMany(dirty.map((cell) => ({ cell, v: undefined }))));
      return;
    }
    if (record) return;
    if (meta) {
      if (id === "grid.edit" && active) return run(() => startEdit(active));
      if (!ctrl && !e.altKey && !e.shiftKey && e.key === "Enter" && active) return run(() => startEdit(active));
      if (id === "grid.setNull") return run(setNullSelected);
      if (id === "grid.deleteRow") return run(deleteRows);
      if (id === "grid.addRow") return run(addRow);
      if (id === "grid.dupRow") return run(duplicateRows);
      // tecla imprimível começa a editar trocando o conteúdo
      if (active && !id && !ctrl && !e.altKey && e.key.length === 1 && !e.nativeEvent.isComposing) return run(() => startEdit(active, e.key));
    }
    // Home/End: começo/fim da linha; Ctrl+Home/Ctrl+End: primeira/última célula
    if ((e.key === "Home" || e.key === "End") && nRows > 0 && visCols.length) {
      e.preventDefault();
      const cur = active ?? { r: 0, c: visCols[0] };
      const end = e.key === "End";
      const next = { r: ctrl ? (end ? nRows - 1 : 0) : cur.r, c: end ? visCols[visCols.length - 1] : visCols[0] };
      if (e.shiftKey && anchor) { setRects((rs) => [...rs.slice(0, -1), norm(anchor, next)]); setActive(next); }
      else pick(next, PLAIN);
      scrollTo(next.r, next.c);
      return;
    }
    const page = Math.max(1, Math.floor(height / ROW_H) - 1);
    const moves: Record<string, [number, number]> = {
      ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1], PageUp: [-page, 0], PageDown: [page, 0],
    };
    const m = moves[e.key];
    if (!m || nRows === 0) return;
    e.preventDefault();
    const cur = active ?? { r: 0, c: visCols[0] ?? 0 };
    const next = { r: Math.min(nRows - 1, Math.max(0, cur.r + m[0])), c: stepCol(cur.c, m[1]) };
    if (e.shiftKey && anchor) { setRects((rs) => [...rs.slice(0, -1), norm(anchor, next)]); setActive(next); }
    else pick(next, PLAIN);
    scrollTo(next.r, next.c);
  };

  const onEditKey = (e: React.KeyboardEvent) => {
    e.stopPropagation();
    if (e.key === "Enter") { e.preventDefault(); commitEdit([1, 0]); }
    else if (e.key === "Tab") { e.preventDefault(); commitEdit([0, e.shiftKey ? -1 : 1]); }
    else if (e.key === "Escape") { e.preventDefault(); editRef.current = null; setEditing(null); requestAnimationFrame(() => wrap.current?.focus()); }
  };

  /** N2: reexecutar uma consulta que o classificador marca como escrita (WHERE com
   *  setval...) pede a confirmação do perfil antes; Bloquear o backend recusa sozinho */
  const writeOk = async (q: string) => {
    if (await api.sqlReadOnly([q], dialect ?? undefined).catch(() => false)) return true;
    if (policyOf(meta?.conn) === "block") return true;
    return confirmWriteFilter(meta?.conn);
  };
  // (BT4) total da instrução original, na mesma conexão: o backend tenta COUNT(*) por fora
  // e, se o banco recusar (JOIN com nomes repetidos, CTE no SQL Server...), conta lendo
  const doCount = async () => {
    if (!queryOk || !sql || !connId) return;
    if (!(await writeOk(sql))) return;
    setCount({ busy: true, text: t.gridCounting, err: false });
    try {
      const n = await api.countRows(connId, sql);
      setCount({ busy: false, text: `${t.gridTotal}: ${n.toLocaleString()} ${t.rows}`, err: false, n });
    } catch (e) {
      setCount({ busy: false, text: String(e), err: true });
    }
  };
  // total só pelo botão Contar linhas (COUNT(*) pesa em tabela grande); some quando a
  // consulta muda ou é refeita. "Buscar mais" mantém as colunas: o total continua valendo
  useEffect(() => { setCount(null); }, [sql, base.columns]);

  // ---- ações da barra: as que não cabem vão para "..." ----
  // linha: um botão dividido (clique adiciona; a seta abre as outras ações de linha)
  // registro / painel de valor: dois ícones colados (liga/desliga)
  // Contar linhas fica no rodapé, junto do total
  // `withAdd`: só no "..." (na seta o botão ao lado já adiciona)
  const rowMenu = (withAdd = false): MenuEntry[] => {
    const n = selRows().length;
    return [
      withAdd && { label: t.geAddRow, icon: "\uf067", keys: keyHint("grid.addRow"), onClick: () => addRow() },
      { label: t.geDupRow, icon: "\uf0c5", keys: keyHint("grid.dupRow"), disabled: n === 0, onClick: duplicateRows },
      "sep",
      { label: t.gmDelRows, icon: "\uf1f8", keys: keyHint("grid.deleteRow"), danger: true, disabled: n === 0, onClick: deleteRows },
    ];
  };
  const actions: { key: string; kid?: string; label: string; icon: string; title: string; on?: boolean; disabled?: boolean; split?: boolean; seg?: "first" | "last"; onClick(): void }[] = [
    ...(meta ? [{ key: "add", kid: "grid.addRow", label: t.geAddRow, icon: "\uf067", title: withKey(t.geAddRow, "grid.addRow"), split: true, onClick: () => addRow() }] : []),
    { key: "rec", kid: "grid.record", label: t.gridRecord, icon: record ? "\uf0ce" : "\uf03a", title: withKey(t.gridRecord, "grid.record"), on: record, seg: "first" as const, onClick: () => setRecord((x) => !x) },
    { key: "val", label: t.gridValuePanel, icon: "\uf0db", title: t.gridValuePanel, on: showValue, seg: "last" as const, onClick: () => setShowValue((x) => !x) },
    { key: "exp", label: t.gridExport, icon: "\uf019", title: t.gridExport, onClick: () => setExporting(true) },
  ];
  const actionKeys = actions.map((a) => a.key + a.label).join("|");
  useLayoutEffect(() => {
    const tools = toolsRef.current, ms = measureRef.current;
    if (!tools || !ms) return;
    const calc = () => {
      if (tools.clientWidth === 0) return; // aba em segundo plano: mantém a conta de antes
      const cs = getComputedStyle(tools);
      const gap = parseFloat(cs.columnGap) || 8;
      const pad = parseFloat(cs.paddingLeft) + parseFloat(cs.paddingRight);
      // o que fica à esquerda (filtro, chips, ID virtual); o filtro tem largura fixa
      let left = 0;
      for (const el of Array.from(tools.children) as HTMLElement[]) {
        if (el.classList.contains("gt-act") || el.classList.contains("gt-measure") || el.classList.contains("spacer")) continue;
        const w = el.getBoundingClientRect().width;
        left += w + gap;
      }
      const ws = (Array.from(ms.children) as HTMLElement[]).map((b) => b.getBoundingClientRect().width);
      const more = ws.pop() ?? 30;
      // folga de 4px: arredondamento e borda dos botões
      const room = tools.clientWidth - pad - left - 4;
      let used = 0, n = 0;
      for (let k = 0; k < ws.length; k++) {
        const rest = k < ws.length - 1 ? more + gap : 0; // lugar para o "..." se nem tudo couber
        if (used + ws[k] + gap + rest > room) break;
        used += ws[k] + gap;
        n++;
      }
      setFit(n);
    };
    calc();
    const ro = new ResizeObserver(calc);
    ro.observe(tools);
    return () => ro.disconnect();
  }, [actionKeys, filters.length, hidden.size, !!needKey, !!meta?.virtual, !!roHint, !!props.showSql]);

  if (ncols === 0) {
    return <p className="pad">{r.affected ?? 0} {pl(r.affected ?? 0, t.affected, t.affected1)} ({fmtMs(r.elapsed_ms)})</p>;
  }

  const first = Math.max(0, Math.floor(top / ROW_H) - OVERSCAN);
  const last = Math.min(nRows, Math.ceil((top + height) / ROW_H) + OVERSCAN);
  const activeValue = active && active.r < nRows ? shownAt(active.r, active.c) : null;
  // painel de valor: edita a célula ativa pelo mesmo caminho do editor do grid (setMany)
  const vpCell = active && active.r < nRows ? active : null;
  const vpRaw = vpCell ? valueAt(vpCell.r, vpCell.c) : undefined;
  const vpReason = !vpCell ? undefined
    : !meta ? roHint ?? t.geRoTable
    : vpRaw?.t === "bytes" ? t.geBinNoEdit
    : isTrunc(vpRaw) ? t.vpTruncNoEdit
    : !editableCol(vpCell.c) ? t.vpRoGenerated
    : undefined;
  const vpEdit: VpEdit | undefined = vpCell && !isDeleted(vpCell.r) ? {
    ok: !vpReason,
    reason: vpReason,
    cellKey: `${r.columns[vpCell.c].name}:${vpCell.r}:${vpCell.c}`,
    apply: (txt) => setMany([{ cell: vpCell, v: txt === null ? NULLV : parseInput(txt, r.columns[vpCell.c].type_name, origAt(vpCell.r, vpCell.c)) }]),
    flush: vpFlush,
  } : undefined;
  const recordPos = Math.min(active?.r ?? 0, Math.max(0, nRows - 1));
  const CHECK = "\uf00c";

  // ---- menus ----

  const sortItems = (c: number): MenuEntry[] => {
    const d = sortOf(c);
    return [
      { label: t.gmAsc, icon: d === "asc" ? CHECK : "\uf0de", onClick: () => setSortDir(c, "asc") },
      { label: t.gmDesc, icon: d === "desc" ? CHECK : "\uf0dd", onClick: () => setSortDir(c, "desc") },
      { label: t.gmNoSort, icon: "\uf0dc", disabled: !anySort, onClick: () => (server ? guarded(() => onServerSort!(r.columns[c].name, null)) : setSort(null)) },
    ];
  };

  const filterItems = (c: number, v: Value | null): MenuEntry[] => {
    const col = r.columns[c];
    const f = (op: FilterOp, val: Value = v ?? NULLV): MenuEntry => ({ label: `${col.name} ${filterLabel(op, val)}`, onClick: () => applyFilter(c, op, val) });
    const cmp = v && v.t !== "null" && v.t !== "bytes";
    return [
      cmp && f("eq"), cmp && f("ne"), cmp && f("gt"), cmp && f("lt"),
      cmp && likeable(col.type_name, v!) && f("like"),
      cmp && "sep",
      f("null", NULLV), f("notnull", NULLV),
      "sep",
      { label: t.gmClearAll, icon: "\uf00d", disabled: !anyFilter, onClick: clearAll },
    ];
  };

  const columnItems = (cols: number[]): MenuEntry[] => [
    { label: cols.length && cols.every((x) => pinned.has(x)) ? t.gmUnpin : t.gmPin, icon: "\uf08d", disabled: cols.length === 0, onClick: () => togglePin(cols) },
    pinned.size > 0 && { label: t.gmUnpinAll, onClick: () => { setPinned(new Set()); saveLayout(layoutKey, { pinned: [] }); } },
    { label: t.gmHideCols, icon: "\uf070", disabled: cols.length === 0 || cols.length >= visCols.length, onClick: () => hideCols(cols) },
    { label: t.gmShowAll, icon: "\uf06e", disabled: hidden.size === 0, onClick: () => setHidden(new Set()) },
    { label: t.gmHideEmpty, onClick: hideEmpty },
    "sep",
    { label: t.gmFit, icon: "\uf07e", disabled: cols.length === 0, onClick: () => fitCols(cols) },
    { label: t.gmGoCol, icon: "\uf002", keys: keyHint("grid.goToColumn"), onClick: () => { setJump({ x: menu?.x ?? 100, y: menu?.y ?? 100, q: "" }); } },
  ];

  const viewItems: MenuEntry[] = [
    { label: t.gridRecord, icon: record ? CHECK : "\uf03a", keys: keyHint("grid.record"), onClick: () => setRecord((x) => !x) },
    { label: t.gridValuePanel, icon: showValue ? CHECK : "\uf0db", onClick: () => setShowValue((x) => !x) },
  ];

  const cellMenu = (cell: Cell): MenuEntry[] => {
    const targets = meta ? targetCells() : [];
    const editT = targets.filter((x) => editableCol(x.c) && !isDeleted(x.r));
    const tcols = [...new Set(editT.map((x) => x.c))];
    const sqliteOld = meta?.conn.driver === "sqlite" && editT.some((x) => !isNewRow(x.r));
    const activeOk = editableCol(cell.c) && !isDeleted(cell.r) && valueAt(cell.r, cell.c)?.t !== "bytes";
    const anyNullable = tcols.some(nullable);
    const rowSel = selRows();
    const rowsDirty = rowSel.some((vr) => { const s = layout[vr]; return "nr" in s || deleted.has(s.ri) || !!edits[s.ri]; });
    const cols = selCols();
    const ri = layout[cell.r] && "ri" in layout[cell.r] ? (layout[cell.r] as { ri: number }).ri : -1;
    const filterVal = ri >= 0 ? r.rows[ri][cell.c] : shownAt(cell.r, cell.c);
    const fk = fkOf(cell.c);
    return [
      // FK: abre a tabela referenciada
      fk && { label: `${t.fkOpen} ${fk.refTable}`, icon: "\uf0c1", keys: keyHint("grid.openForeign"), onClick: () => openForeign(cell) },
      fk && "sep",
      // Editar
      meta && { label: t.geEditCell, icon: "\uf044", keys: keyHint("grid.edit"), disabled: !activeOk, onClick: () => startEdit(cell) },
      meta && { label: t.geSetNull, keys: keyHint("grid.setNull"), icon: "\u2205", disabled: editT.length === 0 || !anyNullable, title: anyNullable ? undefined : t.gmNotNull, onClick: setNullSelected },
      meta && !sqliteOld && { label: t.gmSetDefault, icon: "\uf0e2", disabled: editT.length === 0, onClick: setDefaultSelected },
      meta && tcols.some((c) => temporalExpr(r.columns[c].type_name)) && { label: t.gmNow, icon: "\uf017", onClick: setNowSelected },
      meta && tcols.some(isUuidCol) && { label: t.gmUuid, icon: "\uf084", onClick: setUuidSelected },
      meta && { label: t.gmFromAbove, icon: "\uf062", disabled: !editT.some((x) => x.r > 0), onClick: () => copyFromRow(-1) },
      meta && { label: t.gmFromBelow, icon: "\uf063", disabled: !editT.some((x) => x.r < nRows - 1), onClick: () => copyFromRow(1) },
      meta && editT.some(cellDirty) && { label: t.gmUndoCell, icon: "\uf0e2", onClick: undoCells },
      meta && { label: t.gmRow, icon: "\uf0ce", sub: [
        { label: t.geAddRow, icon: "\uf067", keys: keyHint("grid.addRow"), onClick: () => addRow() },
        { label: t.gmAddBefore, icon: "\uf067", onClick: () => addRow(true) },
        { label: t.geDupRow, icon: "\uf0c5", keys: keyHint("grid.dupRow"), disabled: rowSel.length === 0, onClick: duplicateRows },
        rowsDirty && { label: t.geUndoRow, icon: "\uf0e2", onClick: undoRows },
      ] },
      "sep",
      // Copiar
      meta && { label: t.gmCut, icon: "\uf0c4", keys: keyHint("grid.cut"), disabled: editT.length === 0 || !anyNullable, onClick: cut },
      { label: t.gridCopy, icon: "\uf0c5", keys: keyHint("grid.copy"), onClick: () => copy("tsv") },
      { label: t.gridCopyHeader, keys: keyHint("grid.copyHeader"), onClick: () => copy("tsv", true) },
      { label: t.gridCopyAs, sub: COPY_AS.map((x) => ({ label: x.label, onClick: () => copy(x.f) })) },
      { label: t.gmCopyCols, onClick: copyColNames },
      { label: t.gmCopyRowNums, onClick: copyRowNums },
      meta && { label: t.gmPaste, icon: "\uf0ea", keys: keyHint("grid.paste"), onClick: paste },
      "sep",
      { label: t.gmFilter, icon: "\uf0b0", sub: filterItems(cell.c, filterVal) },
      { label: t.gmSort, icon: "\uf0dc", sub: sortItems(cell.c) },
      { label: t.gmCols, icon: "\uf0db", sub: columnItems(cols) },
      { label: t.gmView, icon: "\uf06e", sub: viewItems },
      "sep",
      { label: t.gridCount, icon: "\uf1ec", disabled: !queryOk || busy || !!count?.busy, onClick: doCount },
      { label: `${t.gridExport}...`, icon: "\uf019", onClick: () => setExporting(true) },
      { label: t.gridSelectAll, keys: keyHint("grid.selectAll"), onClick: selectAll },
      meta && "sep",
      meta && { label: t.gmDelRows, icon: "\uf1f8", keys: keyHint("grid.deleteRow"), danger: true, disabled: rowSel.length === 0, onClick: deleteRows },
    ];
  };

  const headMenu = (c: number): MenuEntry[] => {
    const cols = selCols().length ? selCols() : [c];
    return [
      { label: t.gmSelectCol, icon: "\uf0db", onClick: () => pickCol(c, PLAIN) },
      "sep",
      ...sortItems(c),
      "sep",
      { label: `${r.columns[c].name} IS NULL`, icon: "\uf0b0", onClick: () => applyFilter(c, "null", NULLV) },
      { label: `${r.columns[c].name} IS NOT NULL`, icon: "\uf0b0", onClick: () => applyFilter(c, "notnull", NULLV) },
      anyFilter && { label: t.gmClearAll, icon: "\uf00d", onClick: clearAll },
      "sep",
      { label: cols.every((x) => pinned.has(x)) ? t.gmUnpin : t.gmPin, icon: "\uf08d", onClick: () => togglePin(cols) },
      { label: t.gmHideCols, icon: "\uf070", disabled: cols.length >= visCols.length, onClick: () => hideCols(cols) },
      hidden.size > 0 && { label: t.gmShowAll, icon: "\uf06e", onClick: () => setHidden(new Set()) },
      { label: t.gmFit, icon: "\uf07e", onClick: () => fitCols(cols) },
      { label: t.gmGoCol, icon: "\uf002", keys: keyHint("grid.goToColumn"), onClick: () => { setJump({ x: menu?.x ?? 100, y: menu?.y ?? 100, q: "" }); } },
      "sep",
      { label: t.gmCopyName, icon: "\uf0c5", onClick: () => copyText(cols.map((x) => r.columns[x].name).join(", ")) },
    ];
  };

  const gridFont = () => { const tbl = wrap.current?.querySelector("table"); if (!tbl) return null; const cs = getComputedStyle(tbl); return `${cs.fontSize} ${cs.fontFamily}`; };
  const wstyle = (c: number) => { const w = widths[c]; return w ? { width: w, minWidth: w, maxWidth: w } : undefined; };
  // coluna fixada: largura + distância da esquerda (depois do nº da linha e das fixadas antes dela)
  const pstyle = (c: number): React.CSSProperties | undefined => {
    const left = pinLeft[c];
    return left == null ? wstyle(c) : { ...wstyle(c), left };
  };

  const renderRow = (vr: number) => {
    const s = layout[vr];
    const isNew = "nr" in s;
    const ri = isNew ? -1 : s.ri;
    const del = !isNew && deleted.has(ri);
    const rowEdits = isNew ? undefined : edits[ri];
    // linha da célula ativa marcada
    const trCls = (del ? "deleted" : isNew ? "added" : "") + (active && active.r === vr ? " cross-row" : "");
    return (
      <tr key={isNew ? `n${s.nr.id}` : `o${ri}`} data-r={vr} style={{ height: ROW_H }} className={trCls}>
        <td className="rownum">{isNew ? "+" : ri + 1}</td>
        {visCols.map((j) => {
          const v = valueAt(vr, j);
          const special = v?.t === "default" || v?.t === "expr";
          let cls: string = !v || special ? "def" : v.t;
          if (v?.t === "bool") cls += v.v ? " b-t" : " b-f";
          else if (v?.t === "text" && temporalCols.has(j)) cls += " dt";
          else if (v?.t === "text" && numericCols.has(j)) cls += " num"; // DECIMAL/NUMERIC chegam como texto (sem perder precisão)
          if (pinned.has(j)) cls += " pin" + (j === lastPin ? " pin-last" : "");
          if (rects.length && inRects(rects, vr, j)) cls += " sel";
          if (active && active.r === vr && active.c === j) cls += " act";
          if (saved && !isNew) { const f = saved.map.get(ri); if (f && (f === "row" || f.has(j))) cls += saved.step === 1 ? " saved" : " saved2"; }
          if ((rowEdits && j in rowEdits) || (isNew && v !== undefined)) cls += " dirty";
          if (fkCols.has(j)) cls += " fk";
          if (editing && editing.cell.r === vr && editing.cell.c === j) {
            return (
              <td key={j} data-c={j} className={"editing" + (pinned.has(j) ? " pin" : "")} style={pstyle(j)}>
                <input className="cell-edit" autoFocus spellCheck={false} value={editing.text}
                  onFocus={(e) => { const n = e.currentTarget.value.length; e.currentTarget.setSelectionRange(n, n); }}
                  onChange={(e) => setEditing({ ...editing, text: e.target.value })}
                  onKeyDown={onEditKey} onBlur={() => commitEdit()} />
              </td>
            );
          }
          const text = !v || v.t === "default" ? t.geDefault : v.t === "expr" ? exprSql(dialect, v.v) : cellText(v);
          return (
            <td key={j} data-c={j} className={cls} style={pstyle(j)}
              title={v?.t === "text" && v.v.length > 60 ? v.v.slice(0, 2000) : undefined}>{text}</td>
          );
        })}
      </tr>
    );
  };


  return (
    <div className="grid-box" ref={box}>
      <div className="grid-tools" ref={toolsRef}>
        {props.showSql && props.sql && (
          <span className="grid-sql" title={props.sql + "\n\n" + t.gridSqlCopy}
            onClick={() => navigator.clipboard.writeText(props.sql!).catch(() => {})}>
            <span className="gs-ic">{"\uf1c0"}</span>
            <code>{sqlSummary(props.sql)}</code>
          </span>
        )}
        <label className={"grid-filter-box" + (quick ? " on" : "")} title={t.gridFilterHint}>
          <span className="gf-ic">{"\uf002"}</span>
          <input className="grid-filter" placeholder={t.gridFilter} value={quick} spellCheck={false}
            onChange={(e) => setQuick(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Escape" && quick) { e.stopPropagation(); setQuick(""); } }} />
          {quick && <span className="gf-count">{filtering ? t.gridFiltering : `${view.length}/${r.rows.length}`}</span>}
          {quick && <button type="button" className="gf-clear" title={t.gridClearFilters} onClick={() => setQuick("")}>{"\uf00d"}</button>}
        </label>
        {filters.map((f) => (
          <span key={f.col} className="chip">
            {r.columns[f.col]?.name} {filterLabel(f.op, f.value)}
            <button className="icon" title={t.gridClearFilters}
              onClick={() => setFilters((fs) => fs.filter((x) => x.col !== f.col))}>{"\uf00d"}</button>
          </span>
        ))}
        {hidden.size > 0 && (
          <span className="chip">
            {"\uf070"} {hidden.size} {t.gmHidden}
            <button className="icon" title={t.gmShowAll} onClick={() => setHidden(new Set())}>{"\uf06e"}</button>
          </span>
        )}
        {roHint && !needKey && <span className="muted ro-hint">{"\uf023"} {roHint}</span>}
        {needKey && (
          <button className="ro-hint vk-btn" title={t.vkHint} onClick={() => setVkOpen(true)}>
            {"\uf084"} {roHint} - {t.vkDefine}
          </button>
        )}
        {meta?.virtual && (
          <button className="ro-hint vk-btn on" onClick={() => setVkOpen(true)}
            title={`${t.vkChange}\n\n${meta.keyIdx.map((i) => meta.colNames[i]).join(", ")}`}>
            {"\uf084"} {t.vkActive}: {(() => {
              // resumo curto: todas as colunas, ou as 2 primeiras + quantas faltam (lista inteira na dica)
              const names = meta.keyIdx.map((i) => meta.colNames[i]);
              const total = meta.needKey?.columns.length ?? 0;
              if (names.length > 2 && names.length === total) return t.vkAllShort;
              return names.length <= 2 ? names.join(", ") : `${names.slice(0, 2).join(", ")} +${names.length - 2}`;
            })()}
          </button>
        )}
        {vkOpen && (needKey ?? meta?.needKey) && (
          <VirtualKeyDialog need={(needKey ?? meta?.needKey)!}
            onDone={(saved) => { setVkOpen(false); if (saved) setVkRev((n) => n + 1); }} />
        )}
        <span className="spacer" />
        {/* ações: as que não cabem vão para o menu "..." (a barra nunca quebra linha) */}
        {actions.slice(0, fit).map((a) => (
          a.split ? (
            <span key={a.key} className="gt-act gt-split">
              <button data-key={a.kid} disabled={a.disabled} title={a.title} onClick={a.onClick}>{a.icon}<span className="lbl"> {a.label}</span></button>
              <button className="gt-caret" title={t.gmRow}
                onClick={(e) => { if (justClosedBy(e.currentTarget)) return; const b = e.currentTarget.getBoundingClientRect(); setRowMenuAt({ x: b.right - 220, y: b.bottom + 2 }); }}>{"\uf0d7"}</button>
            </span>
          ) : a.seg ? (
            <button key={a.key} data-key={a.kid} className={"gt-act gt-ic gt-seg-" + a.seg + (a.on ? " on" : "")} disabled={a.disabled} title={a.title} onClick={a.onClick}>{a.icon}</button>
          ) : (
            <button key={a.key} data-key={a.kid} className={"gt-act" + (a.on ? " on" : "")} disabled={a.disabled} title={a.title} onClick={a.onClick}>
              {a.icon}<span className="lbl"> {a.label}</span>
            </button>
          )
        ))}
        {fit < actions.length && (
          <button className="gt-act gt-more" title={t.gridMore}
            onClick={(e) => { if (justClosedBy(e.currentTarget)) return; const b = e.currentTarget.getBoundingClientRect(); setMoreMenu({ x: b.right - 220, y: b.bottom + 2 }); }}>
            {"\uf141"}
          </button>
        )}
        {/* medida das ações (invisível): quanto cada botão ocupa com o texto */}
        <span className="gt-measure" ref={measureRef} aria-hidden>
          {actions.map((a) => a.split
            ? <span key={a.key} className="gt-split"><button tabIndex={-1}>{a.icon}<span className="lbl"> {a.label}</span></button><button tabIndex={-1} className="gt-caret">{"\uf0d7"}</button></span>
            : a.seg ? <button key={a.key} tabIndex={-1} className={"gt-ic gt-seg-" + a.seg}>{a.icon}</button>
            : <button key={a.key} tabIndex={-1}>{a.icon}<span className="lbl"> {a.label}</span></button>)}
          <button tabIndex={-1}>{"\uf141"}</button>
        </span>
      </div>
      <div className="grid-body" onKeyDown={onKey}>
        {record ? (
          <RecordView columns={r.columns} row={nRows ? rowAt(recordPos) : null} pos={recordPos} total={nRows}
            activeCol={active?.c ?? 0}
            onMove={(d) => pick({ r: Math.min(nRows - 1, Math.max(0, recordPos + d)), c: active?.c ?? 0 }, PLAIN)}
            onCol={(c) => pick({ r: recordPos, c }, PLAIN)} />
        ) : (
          <div className="grid-wrap" ref={wrap} tabIndex={0} onScroll={(e) => { setTop(e.currentTarget.scrollTop); nearEnd(e.currentTarget); }}>
            <table className="grid" style={{ ["--rn-w" as string]: `${Math.max(3, String(r.rows.length + added.length).length) + 2.2}ch` }}>
              <thead onMouseDown={onHeadDown} onContextMenu={onHeadContext}>
                <tr>
                  <th className="rownum" title={t.gridSelectAll} onClick={selectAll}>#</th>
                  {visCols.map((i) => {
                    const c = r.columns[i];
                    const d = sortOf(i);
                    return (
                      <th key={i} data-c={i} title={`${c.type_name}\n${t.gmColHint}`} style={pstyle(i)}
                        className={(colSelected(i) ? "sel" : "") + (d ? " sorted" : "") + (pinned.has(i) ? " pin" + (i === lastPin ? " pin-last" : "") : "")}>
                        <span className="th-in">
                          {(() => {
                            const fk = fkOf(i);
                            const pk = meta?.cols[i]?.pk;
                            return fk
                              ? <span className="th-ic fk" title={`FK ${fk.name} -> ${fk.refTable}(${fk.refCols.join(", ")})\n${c.type_name}`}>{"\uf0c1"}</span>
                              : pk
                                ? <span className="th-ic pk" title={`PK\n${c.type_name}`}>{"\uf084"}</span>
                                : <span className="th-ic" title={c.type_name}>{typeIcon(c.type_name)}</span>;
                          })()}
                          <span className="th-name">{c.name}</span>
                          {fkOf(i) && <span className="th-tag fk" title={`${fkOf(i)!.refTable}(${fkOf(i)!.refCols.join(", ")})`}>FK</span>}
                          {(() => {
                            // tipo por extenso só se couber na largura da coluna
                            const w = widths[i], font = gridFont();
                            if (!w || !font || !c.type_name) return null;
                            // nome em negrito + ícone + selo FK + botão de ordenar: o nome nunca é cortado pelo tipo
                            const need = textW(c.name, `700 ${font}`) + textW(c.type_name, font) * 0.86 + 70 + (fkOf(i) ? 34 : 0);
                            return need <= w ? <span className="th-type">{c.type_name.toLowerCase()}</span> : null;
                          })()}
                          <span className={"sort-btn" + (d ? " on" : "")} title={t.gmSortBtn}
                            onMouseDown={(e) => e.stopPropagation()}
                            onClick={(e) => { e.stopPropagation(); cycleSort(i); }}>
                            {d === "asc" ? "\uf0de" : d === "desc" ? "\uf0dd" : "\uf0dc"}
                          </span>
                        </span>
                        <span className="col-rs" title={t.gmColResize}
                          onMouseDown={(e) => startColResize(e, i)}
                          onClick={(e) => e.stopPropagation()}
                          onDoubleClick={(e) => { e.stopPropagation(); fitCols([i]); }} />
                      </th>
                    );
                  })}
                </tr>
              </thead>
              <tbody onMouseDown={onBodyDown} onMouseOver={onBodyOver} onContextMenu={onContext} onDoubleClick={onDouble}>
                {first > 0 && <tr style={{ height: first * ROW_H }} />}
                {Array.from({ length: Math.max(0, last - first) }, (_, i) => renderRow(first + i))}
                {last < nRows && <tr style={{ height: (nRows - last) * ROW_H }} />}
              </tbody>
            </table>
          </div>
        )}
        {showValue && (
          <ValuePanel name={active ? r.columns[active.c].name : null} type={active ? r.columns[active.c].type_name : null}
            value={activeValue} edit={vpEdit} />
        )}
      </div>
      {/* erro: faixa própria acima do rodapé (o rodapé não muda de altura) */}
      {(props.extError || note?.err || count?.err) && (() => {
        const msg = props.extError ? props.extError : note?.err ? note.text : count!.text;
        return (
          <div className={"grid-err" + (errOpen ? " open" : "")}>
            <span className="ge-ic">{"\uf071"}</span>
            <span className="ge-msg" title={errOpen ? undefined : msg}>{msg}</span>
            <button className="icon" title={errOpen ? t.geErrLess : t.geErrMore} onClick={() => setErrOpen((v) => !v)}>{errOpen ? "\uf077" : "\uf078"}</button>
            <button className="icon" title={t.geErrCopy} onClick={() => navigator.clipboard.writeText(msg).catch(() => {})}>{"\uf0c5"}</button>
            <button className="icon" title={t.close} onClick={() => { if (props.extError) props.onClearExtError?.(); else if (note?.err) setNote(null); else setCount(null); setErrOpen(false); }}>{"\uf00d"}</button>
          </div>
        );
      })()}
      {pending > 0 && (
        <div className="edit-bar">
          <span className="edit-count">{pending} {pl(pending, t.geChanges, t.geChanges1)}</span>
          <button disabled={saving} onClick={showScript}>{"\uf121"} {t.geScript}</button>
          <span className="spacer" />
          <button disabled={saving} onClick={discard}>{"\uf0e2"} {t.geDiscard}</button>
          <button className="primary" data-key="grid.save" disabled={saving} title={withKey(t.geSave, "grid.save")} onClick={saveChanges}>
            {saving ? <><Spinner /> {t.geSaving}</> : <>{"\uf0c7"} {t.geSave}</>}
          </button>
        </div>
      )}
      <div className="grid-foot muted">
        {onRefresh && (
          <button className="gf-refresh" data-key="grid.refresh" disabled={busy} title={withKey(t.kRefresh, "grid.refresh")} onClick={refresh}>{"\uf021"} {t.gridReload}{keyHint("grid.refresh") && <span className="gf-key">({keyHint("grid.refresh")})</span>}</button>
        )}
        <span>
          {filtered ? `${view.length} ${t.gridOf} ${r.rows.length}${r.has_more ? "+" : ""}` : `${r.rows.length}${r.has_more ? "+" : ""}`} {pl(filtered ? view.length : r.has_more ? 2 : r.rows.length, t.rows, t.rows1)} - {fmtMs(r.elapsed_ms)}
        </span>
        {r.has_more && (
          <>
            {/* buscar mais relê a consulta: com mudanças pendentes elas se perderiam */}
            <button disabled={busy || pending > 0} onClick={() => void fetchMore()} title={t.fetchMore}>+{settings().pageSize.toLocaleString()} {t.rows}</button>
            <button disabled={busy || pending > 0} onClick={() => void fetchAll()}>{t.fetchAll}</button>
          </>
        )}
        {/* total: tudo carregado = linhas na tela; senão só depois de clicar em Contar linhas */}
        {!r.has_more && !count && <span className="count">{t.gridTotal}: {r.rows.length.toLocaleString()} {pl(r.rows.length, t.rows, t.rows1)}</span>}
        {r.has_more && !count && (
          <button className="gf-count" disabled={!queryOk || busy} title={queryOk ? t.gridCount : t.gridCountOnlyQuery} onClick={() => void doCount()}>
            {"\uf1ec"} {t.gridCount}
          </button>
        )}
        {count && !count.err && <span className="count">{count.text}</span>}
        {note && !note.err && <span>{note.text}</span>}
        <PageSize onApply={onRefresh ? refresh : undefined} />
      </div>
      {rowMenuAt && <CtxMenu x={rowMenuAt.x} y={rowMenuAt.y} onClose={() => setRowMenuAt(null)} items={rowMenu()} />}
      {moreMenu && (
        <CtxMenu x={moreMenu.x} y={moreMenu.y} onClose={() => setMoreMenu(null)}
          items={actions.slice(fit).map((a) => a.split
            ? { label: t.gmRow, icon: a.icon, sub: rowMenu(true) }
            : { label: a.label, icon: a.on ? "\uf00c" : a.icon, disabled: a.disabled, onClick: a.onClick })} />
      )}
      {menu && (
        <CtxMenu x={menu.x} y={menu.y} onClose={() => setMenu(null)}
          items={menu.kind === "cell" ? cellMenu(menu.cell) : headMenu(menu.col)} />
      )}
      {jump && (
        <ColumnJump columns={jumpCols} hidden={hidden} onPick={goToColumn}
          onClose={() => { setJump(null); wrap.current?.focus(); }} />
      )}
      {askTable != null && (
        <div className="overlay" onMouseDown={() => setAskTable(null)}>
          <form className="dialog narrow" onMouseDown={(e) => e.stopPropagation()}
            onSubmit={(e) => { e.preventDefault(); const n = askTable.trim() || "tabela"; setAskTable(null); copy("sql", false, n); }}
            onKeyDown={(e) => { if (e.key === "Escape") setAskTable(null); }}>
            <label>{t.gridTable}
              <input autoFocus value={askTable} spellCheck={false} onChange={(e) => setAskTable(e.target.value)}
                onFocus={(e) => e.currentTarget.select()} />
            </label>
            <div className="buttons">
              <button type="button" onClick={() => setAskTable(null)}>{t.cancel}</button>
              <button type="submit" className="primary">{t.gridCopy}</button>
            </div>
          </form>
        </div>
      )}
      {script != null && (
        <div className="overlay" onMouseDown={() => setScript(null)}>
          <div className="dialog edit-script" onMouseDown={(e) => e.stopPropagation()}
            onKeyDown={(e) => { if (e.key === "Escape") setScript(null); }}>
            <h3>{t.geScriptTitle}</h3>
            <textarea readOnly spellCheck={false} value={script} />
            <div className="buttons">
              <button onClick={async () => {
                try { await writeClipboard(script); flash(t.gridCopied); } catch { flash(t.gridCopyFail, true); }
                setScript(null);
              }}>{"\uf0c5"} {t.gridCopy}</button>
              <button className="primary" autoFocus onClick={() => setScript(null)}>{t.geClose}</button>
            </div>
          </div>
        </div>
      )}
      {exporting && (
        <GridExport columns={r.columns} rows={view.map((i) => r.rows[i])} table={table ?? "tabela"} dialect={dialect ?? null}
          rerun={queryOk && sql && connId ? { id: connId, sql } : null}
          onClose={() => setExporting(false)} onDone={(m) => { setExporting(false); flash(m); }} />
      )}
    </div>
  );
}
