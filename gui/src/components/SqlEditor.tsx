import { RunInline, RunOverlay } from "./RunIndicator";
import { friendlyError } from "../errors";
import Select from "./Select";
import { invoke } from "@tauri-apps/api/core";
import { tablePath } from "../grid/edit";
import { scriptsChanged } from "./ScriptsPanel";
import { settings } from "../settings";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { api, byteOffset, ConnectionConfig, inflightMark, isReadOnlySql, QueryResult } from "../api";
import CodeEditor, { EditorHandle, markError } from "./CodeEditor";
import { errorSpan, stmtOffset } from "../editor/errspan";
import ResultGrid, { fmtMs } from "./ResultGrid";
import { writeClipboard } from "../grid/view";
import { ask, policyCheck } from "./Confirm";
import { t, pl } from "../i18n";
import { flashKey, keyHint, matchArea, useKeymap, withKey } from "../keymap";
import CtxMenu, { justClosedBy, type MenuEntry } from "../grid/CtxMenu";
import { profileOf, tint, useProfiles } from "../profiles";
import { ProfileBadge } from "./ProfileEditor";
import { editorApi } from "../editor/api";
import { formatSql } from "../editor/format";
import { refreshMeta } from "../editor/completion";
import VarsDialog, { type VarsResult } from "../editor/VarsDialog";
import PlanView from "../editor/PlanView";
import TemplatesDialog from "../editor/TemplatesDialog";
import type { PlanResult } from "../editor/api";
import HistoryPanel from "../editor/HistoryPanel";

// linhas por busca: vem das configurações
const page = () => settings().pageSize;
// aba de plano não tem grade
const EMPTY: QueryResult = { columns: [], rows: [], affected: null, has_more: false, elapsed_ms: 0 };

interface Props {
  text: string;
  /** texto gravado no arquivo (marcas de linha modificada); null = sem arquivo */
  savedText?: string | null;
  onText(s: string): void;
  conn: ConnectionConfig | null;
  conns: ConnectionConfig[];
  onConn(id: string | null): void;
  isConnected: boolean;
  autorun: boolean;
  onAutorunDone(): void;
  /** id da aba do App: mantém resultados/log ao trocar de aba */
  tabId?: number;
  /** renomeia a aba (nome do arquivo salvo/aberto) */
  onTitle?(title: string): void;
  /** abre um script em nova aba; devolve o id da aba criada */
  onOpenScript?(title: string, text: string): number | void;
  /** texto gravado no arquivo (a aba deixa de ter alterações não salvas) */
  onSaved?(text: string, path?: string): void;
  /** título da aba (nome do arquivo ao gravar na pasta de scripts) */
  title?: string;
  /** caminho do arquivo desta aba (aberta pelo painel Scripts) */
  path?: string | null;
}

interface LogLine { at: string; sql: string; msg: string; ok: boolean }
interface ResTab { id: number; title: string; r: QueryResult; sql: string; fetch: number | null; plan?: PlanResult }
type Panel = number | "log" | "history" | "none";

interface EdState {
  /** P9: marca de inflightMark ao começar (consultas da conexão pedidas antes desta) */
  mark?: number;
  results: ResTab[];
  log: LogLine[];
  panel: Panel;
  /** arquivo do script (escolhido no diálogo) */
  path: string | null;
  /** próximo número de "Resultado N" */
  seq: number;
  busy: boolean;
  histVersion: number;
  /** aba Log fechada */
  logClosed: boolean;
  /** último erro: faixa vermelha entre o editor e o resultado (também fica no Log) */
  err: string | null;
}

// estado por aba fora do React: a consulta continua e o resultado aparece mesmo
// que o usuário troque de aba no meio da execução
interface Store { s: EdState; subs: Set<() => void> }
const stores = new Map<number | string, Store>();

function getStore(key: number | string): Store {
  let st = stores.get(key);
  if (!st) {
    st = { s: { results: [], log: [], panel: "log", path: null, seq: 1, busy: false, histVersion: 0, logClosed: true, err: null }, subs: new Set() };
    stores.set(key, st);
  }
  return st;
}

/** Libera o estado de uma aba fechada. */
export function dropEditorState(tabId: number) {
  stores.delete(tabId);
}

/** Caminho do arquivo de uma aba recém-aberta. */
function setTabPath(tabId: number, path: string) {
  const st = getStore(tabId);
  st.s = { ...st.s, path };
}

type Mode = "replace" | "new" | "script" | { tab: number };

export default function SqlEditor(p: Props) {
  const handle = useRef<EditorHandle>({ view: null }).current;
  const localKey = useRef("local-" + Math.random()).current;
  const store = getStore(p.tabId ?? localKey);
  const s = useSyncExternalStore(
    (cb) => { store.subs.add(cb); return () => store.subs.delete(cb); },
    () => store.s,
  );
  const set = (f: (s: EdState) => Partial<EdState>) => {
    store.s = { ...store.s, ...f(store.s) };
    store.subs.forEach((cb) => cb());
  };
  const [vars, setVars] = useState<{ names: string[]; params: string[]; resolve(v: VarsResult | null): void } | null>(null);
  const [analyze, setAnalyze] = useState(false);
  const [hasSel, setHasSel] = useState(false);
  const [runMenu, setRunMenu] = useState<{ x: number; y: number } | null>(null);
  const [tplOpen, setTplOpen] = useState(false);
  const cur = useRef(p);
  cur.current = p;

  const addLog = (sql: string, msg: string, ok: boolean) =>
    set((x) => ({ log: [{ at: new Date().toLocaleTimeString(), sql, msg: ok ? msg : friendlyError(msg), ok }, ...x.log].slice(0, 500), err: ok ? x.err : friendlyError(msg) }));

  const fail = (msg: string) => addLog("", msg, false);

  /** Pede valores para ${var} e :param; null = cancelado. */
  const substitute = async (sqls: string[]): Promise<string[] | null> => {
    // uma chamada só (script de 6000 instruções não faz 12000 chamadas)
    const [names, params] = await api.sqlPlaceholders(sqls);
    if (names.length === 0 && params.length === 0) return sqls;
    const values = await new Promise<VarsResult | null>((resolve) => setVars({ names, params, resolve }));
    setVars(null);
    if (!values) return null;
    const driver = cur.current.conn?.driver ?? null;
    return Promise.all(sqls.map(async (q) => {
      const s = names.length ? await editorApi.sqlSubstitute(q, values.vars) : q;
      return params.length ? editorApi.sqlBindParams(s, values.params, driver) : s;
    }));
  };

  // conexão fechada: avisa, conecta e executa quando a conexão abrir
  const pending = useRef<(() => void) | null>(null);
  const connectThen = async (conn: ConnectionConfig, then: () => void) => {
    if (!(await ask(t.edConnectAsk.replace("{0}", conn.name)))) return;
    pending.current = then;
    addLog("", `${t.connecting} ${conn.name}...`, true);
    window.dispatchEvent(new CustomEvent("rustql:connect", { detail: conn.id }));
  };
  useEffect(() => {
    if (!p.isConnected || !pending.current) return;
    const f = pending.current;
    pending.current = null;
    f();
  }, [p.isConnected]);
  // trocou de conexão: o pedido antigo não vale mais
  useEffect(() => { pending.current = null; }, [p.conn?.id]);

  /** sublinha no editor o nome citado no erro (dentro da instrução que falhou) */
  const showErrorAt = (sql: string, msg: string) => {
    const v = handle.view;
    if (!v) return;
    const doc = v.state.doc.toString();
    const at = stmtOffset(doc, sql, v.state.selection.main.head);
    const sp = at == null ? null : errorSpan(msg, sql.trim());
    if (at != null && sp) markError(v, { from: at + sp.from, to: at + sp.to });
  };

  // +N linhas / rolagem infinita: continua o cursor aberto no servidor; sem cursor
  // (driver sem suporte, ou outra consulta passou na frente) refaz com limite maior
  const more = async (tab: ResTab) => {
    const n = page();
    const cur = tab.r.cursor;
    if (cur != null && p.conn) {
      set(() => ({ busy: true, err: null, mark: inflightMark() }));
      let m: QueryResult | null;
      try {
        m = await api.fetchMore(p.conn.id, cur, n);
      } catch (e) {
        set(() => ({ busy: false }));
        addLog(tab.sql, String(e), false);
        return;
      }
      set(() => ({ busy: false }));
      if (m) {
        const add = m;
        set((x) => ({
          results: x.results.map((rt) => rt.id !== tab.id ? rt : {
            ...rt, fetch: (rt.fetch ?? n) + n,
            r: { ...rt.r, rows: [...rt.r.rows, ...add.rows], has_more: add.has_more, cursor: add.cursor },
          }),
        }));
        return;
      }
    }
    run([tab.sql], { tab: tab.id }, (tab.fetch ?? n) + n);
  };

  const run = async (raw: string[], mode: Mode, fetch: number | null = page()) => {
    const conn = cur.current.conn;
    if (!conn || raw.length === 0 || store.s.busy) return;
    if (!cur.current.isConnected) return connectThen(conn, () => run(raw, mode, fetch));
    let sqls: string[] | null;
    try { sqls = await substitute(raw); } catch (e) { return fail(String(e)); }
    if (!sqls) return;
    // classificação do backend: T-SQL sem `;` (`select 1 delete from t`), `\` por dialeto...
    const ro = await api.sqlReadOnly(sqls, conn.driver).catch(() => sqls.every(isReadOnlySql));
    if (!(await policyCheck(conn, t.prodConfirm, !ro))) return;
    // R5: UPDATE/DELETE sem WHERE pergunta antes (Configurações > Comportamento)
    if (!ro && settings().confirmNoWhere && (await api.sqlMissingWhere(sqls, conn.driver).catch(() => false))
      && !(await ask(t.noWhereAsk, true))) return;
    if (store.s.busy) return;
    // o Log fica fechado: só volta quando der erro
    set((x) => ({ busy: true, mark: inflightMark(), logClosed: true, err: null, panel: x.panel === "log" ? (x.results[x.results.length - 1]?.id ?? "none") : x.panel }));
    try {
      const fresh: ResTab[] = [];
      let lastAny: ResTab | null = null;
      let failed = false;
      for (const sql of sqls) {
        try {
          const r = await api.execute(conn.id, sql, fetch);
          // PRINT/RAISERROR/RAISE NOTICE sem resultado nem linha afetada: só a mensagem (antes
          // vinha também um "0 linhas afetadas" para cada PRINT); DML com aviso mostra os dois
          const onlyNotices = !!r.notices?.length && r.columns.length === 0 && !r.affected;
          if (!onlyNotices) {
            addLog(sql, r.affected != null ? `${r.affected} ${pl(r.affected, t.affected, t.affected1)}, ${fmtMs(r.elapsed_ms)}`
              : `${r.rows.length}${r.has_more ? "+" : ""} ${pl(r.has_more ? 2 : r.rows.length, t.rows, t.rows1)}, ${fmtMs(r.elapsed_ms)}`, true);
          }
          // avisos do servidor vão para o Log e o deixam aberto (não somem em silêncio)
          if (r.notices?.length) {
            addLog(sql, r.notices.join("\n"), true); // fica no Log, sem abrir a aba
          }
          // sem conjunto de resultados (DDL/DML): o verificador do editor reconfirma os nomes
          if (r.columns.length === 0) window.dispatchEvent(new CustomEvent("rustql:sql-ran", { detail: conn.id }));
          const tab: ResTab = { id: 0, title: "", r, sql, fetch };
          if (mode === "script") {
            lastAny = tab;
            if (r.columns.length > 0) fresh.push(tab);
          } else place(tab, mode);
        } catch (e) {
          addLog(sql, String(e), false);
          showErrorAt(sql, String(e));
          failed = true;
          break;
        }
      }
      if (mode === "script") {
        // cada conjunto de resultados na sua aba; só DML: mostra o último
        const list = fresh.length ? fresh : lastAny ? [lastAny] : [];
        if (list.length) {
          const tabs = list.map((x, i) => ({ ...x, id: Date.now() + i, title: `${t.edResult} ${i + 1}` }));
          set((x) => ({ results: tabs, seq: tabs.length + 1, panel: failed ? x.panel : tabs[0].id }));
        }
      }
    } catch (e) {
      fail(String(e));
    } finally {
      set((x) => ({ busy: false, histVersion: x.histVersion + 1 }));
    }
  };

  /** Coloca um resultado: substitui a aba atual, a aba indicada ou cria outra. */
  const place = (tab: ResTab, mode: Mode) => {
    set((x) => {
      const target = typeof mode === "object" ? mode.tab
        : mode === "replace" ? (typeof x.panel === "number" ? x.panel : x.results[x.results.length - 1]?.id) : undefined;
      const old = x.results.find((r) => r.id === target);
      if (old) {
        return { results: x.results.map((r) => (r.id === old.id ? { ...tab, id: old.id, title: old.title } : r)), panel: old.id };
      }
      const id = Date.now() + Math.floor(Math.random() * 1000);
      return { results: [...x.results, { ...tab, id, title: `${t.edResult} ${x.seq}` }], seq: x.seq + 1, panel: id };
    });
  };

  // Ctrl+Enter: seleção, ou a instrução sob o cursor
  const runStatement = async (mode: Mode = "replace") => {
    const v = handle.view;
    if (!v) return;
    const { from, to, head } = v.state.selection.main;
    const doc = v.state.doc.toString();
    const sel = doc.slice(from, to).trim();
    if (sel) return runSelection(mode);
    const st = await api.statementAt(doc, byteOffset(doc, head), cur.current.conn?.driver);
    if (st) run([st.text], mode);
  };

  /** Só o texto selecionado; várias instruções na seleção viram uma aba de resultado cada. */
  const runSelection = async (mode: Mode = "replace") => {
    const v = handle.view;
    if (!v) return;
    const { from, to } = v.state.selection.main;
    const sel = v.state.sliceDoc(from, to);
    if (!sel.trim()) return fail(t.edNoSelection);
    const list = (await api.splitSql(sel, cur.current.conn?.driver)).map((x) => x.text);
    if (list.length > 1) run(list, "script"); else run(list, mode);
  };

  /** Plano de execução da seleção ou da instrução sob o cursor (Ctrl+Shift+E). */
  const explain = async () => {
    const conn = cur.current.conn;
    const v = handle.view;
    if (!conn || !v || store.s.busy) return;
    if (!cur.current.isConnected) return connectThen(conn, () => explain());
    const { from, to, head } = v.state.selection.main;
    const doc = v.state.doc.toString();
    let raw = doc.slice(from, to).trim();
    if (!raw) raw = (await api.statementAt(doc, byteOffset(doc, head), cur.current.conn?.driver))?.text ?? "";
    if (!raw) return;
    let sqls: string[] | null;
    try { sqls = await substitute([raw]); } catch (e) { return fail(String(e)); }
    if (!sqls) return;
    const sql = sqls[0];
    // ANALYZE executa de verdade: pede confirmação se altera dados
    const writes = analyze && !(isReadOnlySql(sql) && !/\binto\b/i.test(sql));
    if (writes && !(await ask(t.edAnalyzeConfirm, true))) return;
    if (!(await policyCheck(conn, t.prodConfirm, writes))) return;
    if (store.s.busy) return;
    set(() => ({ busy: true, err: null, mark: inflightMark() }));
    try {
      const plan = await editorApi.explainPlan(conn.id, sql, analyze, writes);
      addLog(plan.sql, `${t.edPlan}, ${fmtMs(plan.elapsed_ms)}`, true);
      set((x) => {
        const old = x.results.find((r) => r.plan);
        const tab: ResTab = { id: old?.id ?? Date.now(), title: t.edPlan, r: EMPTY, sql, fetch: null, plan };
        return { results: old ? x.results.map((r) => (r.id === old.id ? tab : r)) : [...x.results, tab], panel: tab.id };
      });
    } catch (e) {
      addLog(sql, String(e), false);
    } finally {
      set(() => ({ busy: false }));
    }
  };

  // Alt+X: o script inteiro, ou só o trecho selecionado (dividido em instruções)
  const runScript = async () => {
    const v = handle.view;
    const sel = v ? v.state.sliceDoc(v.state.selection.main.from, v.state.selection.main.to) : "";
    const doc = sel.trim() ? sel : v?.state.doc.toString() ?? p.text;
    run((await api.splitSql(doc, cur.current.conn?.driver)).map((x) => x.text), "script");
  };

  const format = () => {
    const v = handle.view;
    if (!v) return;
    const { from, to } = v.state.selection.main;
    const all = from === to;
    const src = all ? v.state.doc.toString() : v.state.sliceDoc(from, to);
    try {
      const out = formatSql(src, p.conn?.driver ?? null, p.conn?.driver === "db2i" && p.conn.properties.naming === "system");
      const range = all ? { from: 0, to: v.state.doc.length } : { from, to };
      v.dispatch({ changes: { ...range, insert: out }, selection: all ? undefined : { anchor: from, head: from + out.length } });
      v.focus();
    } catch (e) {
      fail(`${t.edFormatError}: ${String(e)}`);
    }
  };

  const save = async (saveAs: boolean) => {
    const text = handle.view?.state.doc.toString() ?? p.text;
    try {
      const path = p.path ?? store.s.path ?? null; // a aba manda (renomear no painel muda o caminho)
      // script novo: Ctrl+S grava direto na pasta de scripts (Salvar como abre o diálogo)
      const f = !saveAs && !path
        ? await editorApi.scriptsWrite(p.title?.trim() || "script", text, true)
        : await editorApi.scriptSave(text, saveAs ? null : path, path ? null : (p.title ?? "script"));
      if (!f) return;
      set(() => ({ path: f.path }));
      p.onTitle?.(f.name.replace(/\.sql$/i, ""));
      p.onSaved?.(text, f.path);
      scriptsChanged();
      addLog("", `${t.edSaved} ${f.path}`, true);
    } catch (e) { fail(String(e)); }
  };

  /** Ctrl+clique num nome: abre a tabela/view (dados ou definições, conforme Configurações) */
  const openRef = async (ref: { schema: string | null; name: string }) => {
    const conn = cur.current.conn;
    const label = ref.schema ? `${ref.schema}.${ref.name}` : ref.name;
    if (!conn) { fail(t.edNotConnected); return; }
    if (!cur.current.isConnected) { connectThen(conn, () => openRef(ref)); return; }
    try {
      const hits = await invoke<{ path: string[]; schema: string | null; kind: string }[]>("find_table", { id: conn.id, schema: ref.schema, name: ref.name });
      if (!hits.length) { addLog("", `${t.edRefNotFound}: ${label}`, false); return; }
      let hit = hits[0];
      if (hits.length > 1 && !ref.schema) {
        // sem schema: o padrão da conexão (search_path, banco atual, lista de bibliotecas)
        const def = await tablePath(conn, ref.name).catch(() => null);
        hit = hits.find((h) => def && h.schema?.toLowerCase() === def[0].toLowerCase()) ?? hit;
      }
      window.dispatchEvent(new CustomEvent("rustql:open-object", { detail: { connId: conn.id, path: hit.path } }));
    } catch (e) { fail(String(e)); }
  };

  const open = async () => {
    try {
      const f = await editorApi.scriptOpen();
      if (!f) return;
      if (f.copied_from) {
        scriptsChanged();
        window.dispatchEvent(new CustomEvent("rustql:status", { detail: t.edCopiedFrom.replace("{0}", f.copied_from) }));
      }
      const current = handle.view?.state.doc.toString() ?? p.text;
      if (current.trim() && p.onOpenScript) {
        const id = p.onOpenScript(f.name, f.text);
        if (typeof id === "number") setTabPath(id, f.path);
        return;
      }
      if (current.trim() && !(await ask(t.edOpenReplace))) return;
      p.onText(f.text);
      set(() => ({ path: f.path }));
      p.onTitle?.(f.name.replace(/\.sql$/i, ""));
      p.onSaved?.(f.text, f.path);
    } catch (e) { fail(String(e)); }
  };

  const refreshCompletion = async () => {
    if (!p.conn || !p.isConnected) return;
    try { await refreshMeta(p.conn.id); addLog("", t.edMetaRefreshed, true); } catch (e) { fail(String(e)); }
  };

  /** Log: seleciona a instrução no editor (se ainda estiver lá) */
  const selectInEditor = (sql: string) => {
    const v = handle.view;
    if (!v) return;
    const i = v.state.doc.toString().indexOf(sql.trim());
    if (i < 0) return;
    v.dispatch({ selection: { anchor: i, head: i + sql.trim().length }, scrollIntoView: true });
    v.focus();
  };
  const insertText = (sql: string) => {
    const v = handle.view;
    if (!v) return;
    const { from, to } = v.state.selection.main;
    const before = from > 0 ? v.state.sliceDoc(from - 1, from) : "\n";
    const text = (before === "\n" ? "" : "\n") + sql;
    v.dispatch({ changes: { from, to, insert: text }, selection: { anchor: from + text.length } });
    v.focus();
  };

  // painel lateral (Log / Histórico), ao lado do editor e do resultado
  const [side, setSide] = useState<"log" | "history" | null>(() => (localStorage.getItem("edSide") as "log" | "history" | null) || null);
  const openSide = (v: "log" | "history" | null) => {
    setSide(v);
    if (v) localStorage.setItem("edSide", v); else localStorage.removeItem("edSide");
  };
  const toggleSide = (v: "log" | "history") => openSide(side === v ? null : v);
  const toggleHistory = () => toggleSide("history");
  const [logQ, setLogQ] = useState("");
  // erros que entraram no Log desde a última vez que ele ficou aberto
  const [logSeen, setLogSeen] = useState(s.log.length);
  useEffect(() => { if (side === "log") setLogSeen(s.log.length); }, [side, s.log.length]);
  const unseenErr = side === "log" ? 0 : s.log.slice(0, Math.max(0, s.log.length - logSeen)).filter((l) => !l.ok).length;
  const [sideW, setSideW] = useState(() => Number(localStorage.getItem("edSideW")) || 340);
  const saveSideW = (w: number) => {
    const v = Math.round(Math.min(Math.max(w, 240), 700));
    setSideW(v);
    localStorage.setItem("edSideW", String(v));
  };
  const startSideResize = (e: React.MouseEvent) => {
    e.preventDefault();
    const x0 = e.clientX, w0 = sideW;
    document.body.classList.add("resizing-h");
    const move = (ev: MouseEvent) => saveSideW(w0 - (ev.clientX - x0));
    const up = () => {
      document.body.classList.remove("resizing-h");
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  // atalhos (Configurações > Atalhos). Na captura, antes do CodeMirror: no WebKitGTK o Ctrl+Enter inseria uma linha.
  const onKey = (e: React.KeyboardEvent) => {
    const el = e.target as HTMLElement;
    if (el.closest(".overlay")) return;
    // no grid valem os atalhos do grid (Ctrl+S grava as mudanças, não o script)
    if (el.closest(".grid-box") && matchArea(e, "grid")) return;
    const id = matchArea(e, "editor");
    const acts: Record<string, () => void> = {
      "editor.run": () => runStatement("replace"),
      "editor.runNewTab": () => runStatement("new"),
      "editor.runScript": runScript,
      "editor.runSelection": () => runSelection("replace"),
      "editor.cancel": () => { if (cur.current.conn && store.s.busy) api.cancel(cur.current.conn.id); },
      "editor.explain": explain,
      "editor.format": format,
      "editor.history": toggleHistory,
      "editor.open": open,
      "editor.save": () => save(false),
      "editor.saveAs": () => save(true),
    };
    const act = id ? acts[id] : undefined;
    if (!act) return;
    e.preventDefault();
    e.stopPropagation();
    flashKey(id!, e.target);
    act();
  };

  // aberto por "Ver dados": roda assim que a aba aparece
  useEffect(() => {
    if (p.autorun && p.isConnected) { p.onAutorunDone(); runScript(); }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.autorun, p.isConnected]);

  const closeResult = (id: number) => set((x) => {
    const rest = x.results.filter((r) => r.id !== id);
    return { results: rest, panel: x.panel === id ? (rest[rest.length - 1]?.id ?? (x.logClosed ? "none" : "log")) : x.panel };
  });

  const canRun = !!p.conn && p.isConnected && !s.busy;
  const cancelRun = () => { if (p.conn) api.cancel(p.conn.id); };
  const profs = useProfiles();
  const tn = tint(p.conn, profs);
  const prof = profileOf(p.conn, profs);
  useKeymap(); // dicas dos botões seguem os atalhos configurados
  const active = typeof s.panel === "number" ? s.results.find((r) => r.id === s.panel) : undefined;
  const panel = active ? active.id : s.panel === "history" ? "history" : typeof s.panel === "number" ? "log" : s.panel;
  // aba de resultado ativa sempre visível (Ctrl+\ cria abas no fim da faixa)
  const rtabs = useRef<HTMLDivElement>(null);
  useEffect(() => {
    rtabs.current?.querySelector(".res-tab.on")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [panel, s.results.length]);
  // sem resultado aberto: o editor ocupa tudo
  const collapsed = !active;

  // altura do painel de resultados/log (arrastável; vale para todas as abas)
  const box = useRef<HTMLDivElement>(null);
  const [resH, setResH] = useState<number | null>(() => Number(localStorage.getItem("resultH")) || null);
  const saveResH = (h: number | null) => {
    if (h == null) { setResH(null); localStorage.removeItem("resultH"); return; }
    const total = box.current?.clientHeight ?? window.innerHeight;
    const v = Math.round(Math.min(Math.max(h, 80), total - 120));
    setResH(v);
    localStorage.setItem("resultH", String(v));
  };
  const startResize = (e: React.MouseEvent) => {
    e.preventDefault();
    const y0 = e.clientY;
    const h0 = (e.currentTarget.nextElementSibling as HTMLElement).offsetHeight;
    document.body.classList.add("resizing-v");
    const move = (ev: MouseEvent) => saveResH(h0 - (ev.clientY - y0));
    const up = () => {
      document.body.classList.remove("resizing-v");
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  // menu da setinha do Executar
  const runItems = (): MenuEntry[] => [
    { label: t.execStatement, icon: "\uf04b", keys: keyHint("editor.run"), disabled: !canRun, onClick: () => runStatement("replace") },
    { label: t.edRunNewTab, icon: "\uf0fe", keys: keyHint("editor.runNewTab"), disabled: !canRun, onClick: () => runStatement("new") },
    { label: t.execScript, icon: "\uf04e", keys: keyHint("editor.runScript"), disabled: !canRun, onClick: runScript },
    { label: t.edRunSelection, icon: "\uf246", keys: keyHint("editor.runSelection"), disabled: !canRun || !hasSel, onClick: () => runSelection("replace") },
    "sep",
    { label: t.edExplain, icon: "\uf0e8", keys: keyHint("editor.explain"), disabled: !canRun, onClick: explain },
  ];

  return (
    <div className={"editor" + tn.cls} style={tn.style} ref={box} onKeyDownCapture={onKey}>
      {/* moldura do perfil (Configurações > Perfis > Estilo): faixa com nome e servidor */}
      {prof?.color && p.conn && (
        <div className="prof-strip">
          <span>{prof.policy !== "allow" && <>{"\uf071"} </>}{prof.name.toUpperCase()} · {p.conn.name}</span>
          <span>{p.conn.driver === "sqlite" ? p.conn.database : `${p.conn.user ? p.conn.user + "@" : ""}${p.conn.host}`}</span>
        </div>
      )}
      <div className="toolbar ed-toolbar">
        {/* executar: botão principal (vira Parar enquanto roda) + variantes na setinha */}
        <span className="et-split">
          {s.busy
            ? <button className="et-main et-stop" data-key="editor.cancel" title={withKey(t.stop, "editor.cancel")} onClick={() => p.conn && api.cancel(p.conn.id)}>{"\uf04d"} {t.tbStop}</button>
            : <button className="et-main" data-key="editor.run" disabled={!canRun} title={withKey(t.execStatement, "editor.run")} onClick={() => runStatement("replace")}>{"\uf04b"} {t.tbRun}</button>}
          <button className="et-caret" disabled={s.busy} title={t.tbRunMore}
            onClick={(e) => { if (justClosedBy(e.currentTarget)) return; const r = e.currentTarget.parentElement!.getBoundingClientRect(); setRunMenu({ x: r.left, y: r.bottom + 2 }); }}>{"\uf0d7"}</button>
        </span>
        <button className={"toggle" + (analyze ? " on" : "")} title={t.edAnalyzeHint} onClick={() => setAnalyze(!analyze)}>{t.edAnalyze}</button>
        <span className="sep" />
        <span className="et-seg">
          <button data-key="editor.format" title={withKey(t.edFormat, "editor.format")} onClick={format}>{"\uf036"}</button>
          <button title={t.tplTitle} onClick={() => setTplOpen(true)}>{"\uf121"}</button>
        </span>
        <span className="et-seg">
          <button data-key="editor.open" title={withKey(t.edOpen, "editor.open")} onClick={open}>{"\uf07c"}</button>
          <button data-key="editor.save" title={withKey(t.edSave, "editor.save")} onClick={() => save(false)}>{"\uf0c7"}</button>
        </span>
        <span className="et-seg">
          <button disabled={!p.conn || !p.isConnected} title={t.edRefreshMeta} onClick={refreshCompletion}>{"\uf021"}</button>
        </span>
        <span className="sep" />
        <Select value={p.conn?.id ?? ""} onChange={(e) => p.onConn(e.target.value || null)}>
          <option value="">[{t.noConnSelected}]</option>
          {p.conns.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
        </Select>
        <ProfileBadge conn={p.conn} />
        {s.busy && <span className="busy-note"><RunInline /></span>}
        {s.path && <span className="muted small path" title={s.path}>{s.path}</span>}
        {/* painel lateral: Log (com erros não vistos) e Histórico */}
        <span className="et-side">
          <button className={side === "log" ? "on" : ""} onClick={() => toggleSide("log")}>
            {"\uf03a"} {t.log}{unseenErr > 0 && <span className="et-badge">{unseenErr}</span>}
          </button>
          <button className={side === "history" ? "on" : ""} data-key="editor.history" title={withKey(t.edHistory, "editor.history")} onClick={toggleHistory}>
            {"\uf1da"} {t.edHistory}
          </button>
        </span>
      </div>
      {runMenu && <CtxMenu x={runMenu.x} y={runMenu.y} onClose={() => setRunMenu(null)} items={runItems()} />}
      <div className="ed-body">
      <div className="ed-main">
      <CodeEditor
        value={p.text}
        dialect={p.conn?.driver ?? null}
        completion={{
          connId: p.conn?.id ?? null,
          driver: p.conn?.driver ?? null,
          connected: p.isConnected,
          systemNaming: p.conn?.driver === "db2i" && p.conn.properties.naming === "system",
        }}
        onChange={p.onText}
        baseline={p.savedText ?? null}
        handle={handle}
        onCtrlClick={openRef}
        cursorKey={String(p.tabId)}
        onSelection={setHasSel}
      />
      {s.err && <ErrStrip msg={s.err} onClose={() => set(() => ({ err: null }))} />}
      {collapsed ? (
        // sem resultado: o editor ocupa tudo (executando: barra fina com o tempo e cancelar)
        s.busy ? <div className="panel-tabs result-collapsed"><RunInline onCancel={cancelRun} /></div> : null
      ) : <>
      <div className="hsplitter" title={t.resizeHint} onMouseDown={startResize}
        onDoubleClick={() => saveResH(null)} />
      <div className="result-panel" style={resH ? { flexBasis: resH } : undefined}>
        {/* executando: barra correndo + tempo + cancelar por cima do resultado/log */}
        {s.busy && <RunOverlay solid={!active} connId={p.conn?.id} mark={s.mark} onCancel={cancelRun} />}
        <div className="panel-tabs ed-rtabs" ref={rtabs}
          onWheel={(e) => { const d = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY; e.currentTarget.scrollLeft += d; }}>
          {s.results.map((r) => (
            <span key={r.id} className={"res-tab" + (panel === r.id ? " on" : "")}
              onAuxClick={(e) => e.button === 1 && closeResult(r.id)}>
              <button className={panel === r.id ? "on" : ""} title={r.sql.slice(0, 500)} onClick={() => set(() => ({ panel: r.id }))}>
                <span className="rt-ic">{r.plan ? "\uf0e8" : r.r.affected != null ? "\uf044" : "\uf0ce"}</span>
                {r.title}
                {/* quantas linhas trouxe (ou alterou) */}
                {!r.plan && (
                  <span className="rt-count">
                    {r.r.affected != null
                      ? `${r.r.affected.toLocaleString()} ${pl(r.r.affected, t.rtChanged, t.rtChanged1)}`
                      : `${r.r.rows.length.toLocaleString()}${r.r.has_more ? "+" : ""}`}
                  </span>
                )}
              </button>
              <button className="icon close" title={t.edCloseResult} onClick={() => closeResult(r.id)}>{"\uf00d"}</button>
            </span>
          ))}
        </div>
        {active?.plan ? (
          <PlanView key={active.id} plan={active.plan} />
        ) : active ? (
          <ResultGrid
            key={active.id}
            r={active.r}
            busy={s.busy}
            sql={active.sql}
            showSql
            connId={p.conn?.id ?? null}
            dialect={p.conn?.driver ?? null}
            onFetchMore={() => void more(active)}
            onFetchAll={() => run([active.sql], { tab: active.id }, null)}
            onRefresh={() => run([active.sql], { tab: active.id }, page() /* volta à 1ª página, mesmo depois de Buscar tudo */)}
          />
        ) : null}
      </div>
      </>}
      </div>
      {side && (
        <aside className="ed-side" style={{ width: sideW }}>
          <div className="sd-resize" title={t.resizeHint} onMouseDown={startSideResize} onDoubleClick={() => saveSideW(340)} />
          {side === "history" ? (
            <HistoryPanel version={s.histVersion} onInsert={insertText} onError={fail} />
          ) : (
            <>
              <div className="sd-bar">
                <input placeholder={t.logFilter} value={logQ} spellCheck={false} onChange={(e) => setLogQ(e.target.value)} />
                <button className="icon" title={t.logClear} disabled={!s.log.length} onClick={() => set(() => ({ log: [] }))}>{"\uf1f8"}</button>
              </div>
              <div className="sd-list">
                {s.log.length === 0 && <p className="muted pad">{t.emptyResult}</p>}
                {s.log.filter((l) => !logQ || (l.sql + " " + l.msg).toLowerCase().includes(logQ.toLowerCase())).map((l, i) => {
                  const sql = l.sql.replace(/\s+/g, " ").trim();
                  return (
                    <div key={i} className={"sd-item" + (l.ok ? "" : " err") + (sql ? "" : " plain")}
                      onClick={() => sql && selectInEditor(l.sql)} title={sql ? `${l.sql.slice(0, 2000)}\n\n${t.logPick}` : undefined}>
                      <div className="sd-meta">
                        <span><span className="sd-ic">{l.ok ? "\uf00c" : "\uf00d"}</span> {l.at}</span>
                        {sql && l.ok && <span>{l.msg}</span>}
                      </div>
                      {sql && <div className="sd-sql">{sql}</div>}
                      {(!sql || !l.ok) && <div className="sd-msg">{l.msg}</div>}
                    </div>
                  );
                })}
              </div>
            </>
          )}
        </aside>
      )}
      </div>
      {vars && <VarsDialog names={vars.names} params={vars.params} onDone={vars.resolve} />}
      {tplOpen && <TemplatesDialog onClose={() => { setTplOpen(false); handle.view?.focus(); }} />}
    </div>
  );
}

/** erro da execução: uma linha vermelha (expandir, copiar, fechar), como a do grid */
function ErrStrip({ msg, onClose }: { msg: string; onClose(): void }) {
  const [open, setOpen] = useState(false);
  return (
    <div className={"grid-err ed-err" + (open ? " open" : "")}>
      <span className="ge-ic">{"\uf071"}</span>
      <span className="ge-msg" title={open ? undefined : msg}>{msg}</span>
      <button className="icon" title={open ? t.geErrLess : t.geErrMore} onClick={() => setOpen((v) => !v)}>{open ? "\uf077" : "\uf078"}</button>
      <button className="icon" title={t.geErrCopy} onClick={() => void writeClipboard(msg).catch(() => {})}>{"\uf0c5"}</button>
      <button className="icon" title={t.close} onClick={onClose}>{"\uf00d"}</button>
    </div>
  );
}
