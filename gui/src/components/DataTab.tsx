import { isSingleFragment } from "../grid/fragment";
import { useCallback, useEffect, useRef, useState } from "react";
import { friendlyError } from "../errors";
import { api, ConnectionConfig, inflightMark, isConfirmWrite, QueryResult, qualifiedName } from "../api";
import { t } from "../i18n";
import { settings } from "../settings";
import ResultGrid from "./ResultGrid";
import { colIdent } from "../grid/sqlfilter";
import { entityApi } from "../entity/api";
import type { SortDir } from "../grid/view";
import Spinner from "./Spinner";
import { RunOverlay } from "./RunIndicator";
import SqlField, { type FieldCol, type SqlFieldHandle } from "./SqlField";

const WHERE_KW = ["AND", "OR", "NOT", "LIKE", "IN", "IS NULL", "IS NOT NULL", "BETWEEN", "EXISTS", "UPPER", "LOWER", "TRIM", "CURRENT_DATE", "CURRENT_TIMESTAMP"];
const ORDER_KW = ["ASC", "DESC", "NULLS FIRST", "NULLS LAST"];
import { tint, useProfiles } from "../profiles";
import { ProfileBadge } from "./ProfileEditor";
import { binding, flashKey, match } from "../keymap";
import { policyOf, profileOf } from "../profiles";
import { confirmWriteFilter } from "./Confirm";

interface Props {
  conn: ConnectionConfig;
  path: string[];
  isConnected: boolean;
  /** filtro salvo na aba (sobrevive a troca de aba) */
  where: string;
  orderBy: string;
  onFilter(where: string, orderBy: string): void;
  onOpenScript(title: string, text: string): void;
}

/** nome de coluna dentro de um ORDER BY (sem aspas, sem diferenciar maiúsculas) */
const mentions = (ob: string, col: string) =>
  ` ${ob.replace(/[`"[\]]/g, " ").toLowerCase()} `.split(/[^\w$#@]+/).includes(col.toLowerCase());

const clean = (s: string) => s.trim().replace(/;+\s*$/, "").replace(/^where\s+/i, "").replace(/^order\s+by\s+/i, "");

/** ORDER BY de uma coluna só (indicador no cabeçalho do grid); senão null */
function parseOrder(ob: string): { name: string; dir: SortDir } | null {
  const m = clean(ob).match(/^("(?:[^"]|"")+"|`[^`]+`|\[[^\]]+\]|[\w#@$]+)\s*(asc|desc)?$/i);
  if (!m) return null;
  const id = m[1];
  const name = /^["`[]/.test(id) ? id.slice(1, -1).replace(/""/g, '"') : id;
  return { name, dir: (m[2]?.toLowerCase() ?? "asc") as SortDir };
}

/** Aba de dados de uma tabela: grid ocupando tudo + uma linha de WHERE / ORDER BY (como o DBeaver). */
export default function DataTab({ conn, path, isConnected, where, orderBy, onFilter, onOpenScript }: Props) {
  const name = qualifiedName(conn.driver, path, conn.properties);
  const [w, setW] = useState(where);
  const [o, setO] = useState(orderBy);
  const [r, setR] = useState<QueryResult | null>(null);
  const [sql, setSql] = useState("");
  const [busy, setBusy] = useState(false);
  // conexão fechada: mostra o aviso com o botão de conectar (os dados carregam ao conectar)
  const [closed, setClosed] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // N14: filtro salvo que altera dados não roda sozinho (sessão restaurada, reconexão)
  const [held, setHeld] = useState(false);
  // filtro que grava já confirmado nesta aba (WHERE\0ORDER BY)
  const okFilter = useRef<string | null>(null);
  // perfil atual (o run abaixo é memorizado só pela conexão)
  // P9: consultas desta conexão pedidas antes desta (a sessão é uma só: esta espera)
  const [mark, setMark] = useState(0);
  const connRef = useRef(conn);
  connRef.current = conn;
  const fetchRef = useRef<number | null>(null);
  const whereInput = useRef<SqlFieldHandle>(null);
  // colunas para o autocompletar (ficam mesmo se a próxima consulta der erro)
  const [cols, setCols] = useState<FieldCol[]>([]);
  useEffect(() => { if (r?.columns.length) setCols(r.columns.map((c) => ({ name: c.name, type_name: c.type_name }))); }, [r]);

  // chave primária: sem ORDER BY a aba ordena por ela (o PG devolve a linha editada no fim),
  // e no MySQL/SQLite ela desempata o ORDER BY (páginas com LIMIT/OFFSET não repetem/pulam linhas)
  const pkRef = useRef<{ key: string; p: Promise<string[]> } | null>(null);
  const pkCols = () => {
    const key = `${conn.id}\u0000${path.join("\u0000")}`;
    if (pkRef.current?.key !== key) {
      const p = entityApi.get(conn.id, path)
        .then((e) => (e.kind === "table" ? e.columns.filter((c) => c.pk).map((c) => c.name) : []))
        .catch(() => { if (pkRef.current?.p === p) pkRef.current = null; return [] as string[]; });
      pkRef.current = { key, p };
    }
    return pkRef.current.p;
  };
  const pkKnown = useRef<string[]>([]);

  const build = (wh: string, ob: string, pk: string[] = pkKnown.current) => {
    let q = `SELECT * FROM ${name}`;
    if (clean(wh)) q += ` WHERE ${clean(wh)}`;
    const ord = clean(ob);
    const keys = pk.map((c) => colIdent(conn.driver, c));
    const stateless = conn.driver === "mysql" || conn.driver === "mariadb" || conn.driver === "sqlite";
    if (!ord) { if (keys.length) q += ` ORDER BY ${keys.join(", ")}`; }
    else {
      const extra = stateless ? keys.filter((_, i) => !mentions(ord, pk[i])) : [];
      q += ` ORDER BY ${[ord, ...extra].join(", ")}`;
    }
    return q;
  };

  /** `auto`: carga sem clique do usuário (abrir a aba, restaurar a sessão, reconectar) */
  const run = useCallback(async (wh: string, ob: string, fetch: number | null = settings().pageSize, auto = false) => {
    if (!isConnected) { setErr(null); setClosed(true); return; }
    setClosed(false);
    // WHERE / ORDER BY são um pedaço da consulta: `;` fora de string seria outra instrução
    if (!isSingleFragment(wh, conn.driver) || !isSingleFragment(ob, conn.driver)) { setErr(t.dfOneStmt); return; }
    setBusy(true);
    setErr(null);
    setMark(inflightMark());
    fetchRef.current = fetch;
    try {
      pkKnown.current = await pkCols();
      const q = build(wh, ob);
      // N2: filtro com função que grava (setval...) passa pelo mesmo classificador e
      // pela mesma confirmação do perfil que o editor; erro no classificador = escrita
      // o mesmo filtro já confirmado (Buscar mais, Recarregar) não pergunta de novo
      const fk = `${wh}\u0000${ob}`;
      const writes = (clean(wh) || clean(ob)) ? !(await api.sqlReadOnly([q], conn.driver).catch(() => false)) : false;
      /** `false`: não executar (segurou, bloqueou ou o usuário cancelou) */
      const confirmWrite = async () => {
        const c = connRef.current;
        if (auto) { setHeld(true); setErr(t.dfHeldWrite); return false; }
        if (policyOf(c) === "block") { setErr(`${t.policyBlocked} (${profileOf(c)?.name ?? ""})`); return false; }
        if (okFilter.current !== fk && !(await confirmWriteFilter(c))) return false;
        okFilter.current = fk;
        return true;
      };
      if (writes && !(await confirmWrite())) return;
      setHeld(false);
      let res: QueryResult;
      try {
        res = await api.execute(conn.id, q, fetch, [wh, ob], writes || undefined);
      } catch (e) {
        // o backend classificou como escrita e a tela não: pergunta e repete confirmado
        if (writes || !isConfirmWrite(e)) throw e;
        if (!(await confirmWrite())) return;
        setHeld(false);
        res = await api.execute(conn.id, q, fetch, [wh, ob], true);
      }
      setR(res);
      setSql(q);
      onFilter(wh, ob);
    } catch (e) {
      setErr(friendlyError(String(e)));
    } finally {
      setBusy(false);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [conn.id, name, isConnected]);

  // +N linhas / rolagem infinita: continua o cursor aberto no servidor; sem cursor
  // (driver sem suporte, ou outra consulta passou na frente) refaz com limite maior
  const more = async () => {
    const n = settings().pageSize;
    const cur = r?.cursor;
    if (r && cur != null) {
      setBusy(true);
      setErr(null);
      setMark(inflightMark());
      try {
        const m = await api.fetchMore(conn.id, cur, n);
        if (m) {
          setR({ ...r, rows: [...r.rows, ...m.rows], has_more: m.has_more, cursor: m.cursor, elapsed_ms: m.elapsed_ms });
          fetchRef.current = (fetchRef.current ?? n) + n;
          return;
        }
      } catch (e) {
        setErr(friendlyError(String(e)));
        return;
      } finally {
        setBusy(false);
      }
    }
    run(where, orderBy, (fetchRef.current ?? n) + n);
  };

  // desconectou (pelo usuário ou porque caiu): descarrega os dados da tela
  useEffect(() => { if (!isConnected) { setR(null); setSql(""); setErr(null); setClosed(true); } }, [isConnected]);
  // abre já carregado
  useEffect(() => { run(where, orderBy, settings().pageSize, true); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [conn.id, name, isConnected]);

  const apply = () => run(w, o);
  // Ctrl+L: vai para o WHERE; de novo dentro do WHERE/ORDER BY, volta ao grid (só a aba de dados visível)
  const boxRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (!match(e, "data.where")) return;
      const box = boxRef.current;
      const act = document.activeElement as HTMLElement | null;
      if (!box || !box.offsetParent || act?.closest(".overlay")) return;
      e.preventDefault();
      e.stopPropagation();
      const grid = box.querySelector<HTMLElement>(".grid-wrap");
      if (grid && act && box.contains(act) && act.closest(".data-filter .sql-field")) grid.focus();
      else whereInput.current?.focus();
    };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, []);
  const clear = () => { setW(""); setO(""); run("", ""); whereInput.current?.focus(); };
  const key = (e: { key: string; preventDefault(): void }) => {
    if (e.key === "Enter") { e.preventDefault(); apply(); }
    // Esc desfaz o que foi digitado e não aplicado (não apaga o filtro aplicado; para isso há o X)
    else if (e.key === "Escape" && (w !== where || o !== orderBy)) { e.preventDefault(); setW(where); setO(orderBy); }
  };
  const dirty = w !== where || o !== orderBy || held;

  // menu do grid: ordenação e filtro rodam no servidor
  const serverSort = (col: string, dir: SortDir | null) => {
    const ob = dir ? `${colIdent(conn.driver, col)} ${dir.toUpperCase()}` : "";
    setO(ob);
    run(w, ob);
  };
  const serverFilter = (cond: string | null) => {
    if (cond == null) { setW(""); setO(""); run("", ""); return; }
    const cur = clean(w);
    // OR no filtro atual: parênteses antes de somar com AND
    const nw = !cur ? cond : /\bor\b/i.test(cur) ? `(${cur}) AND ${cond}` : `${cur} AND ${cond}`;
    setW(nw);
    run(nw, o);
  };

  const tn = tint(conn, useProfiles());
  // F5 fora do grid (filtro, botões): roda de novo; o grid trata o seu e pergunta se há mudanças
  const onTabKey = (e: React.KeyboardEvent) => {
    if (e.defaultPrevented || busy || !match(e, "grid.refresh") || (e.target as HTMLElement).closest(".grid-box")) return;
    e.preventDefault();
    flashKey("grid.refresh", e.target);
    run(where, orderBy);
  };

  return (
    <div ref={boxRef} className={"editor data-tab" + tn.cls} style={tn.style} onKeyDown={onTabKey}>
      <div className="data-filter">
        <span className="df-label">WHERE</span>
        <span className="df-where df-keyed">
          <SqlField ref={whereInput} className="df-where-in" value={w} placeholder={t.dfWherePh}
            columns={cols} keywords={WHERE_KW} dialect={conn.driver} onChange={setW} onKeyDown={key} />
          {binding("data.where") && <kbd className="df-kbd" title={t.kFocusWhere}>{binding("data.where")}</kbd>}
        </span>
        <span className="df-label">ORDER BY</span>
        <SqlField className="df-order" value={o} placeholder={t.dfOrderPh}
          columns={cols} keywords={ORDER_KW} dialect={conn.driver} onChange={setO} onKeyDown={key} />
        <button className={"df-apply" + (dirty ? " primary" : "")} disabled={busy} onClick={apply} title={t.dfApplyHint}>
          {busy ? <Spinner size={11} /> : "\uf0b0"} {t.dfApply}
        </button>
        <button className="icon" disabled={busy || (!w && !o && !where && !orderBy)} onClick={clear} title={t.dfClear}>{"\uf00d"}</button>
        {busy
          ? <button className="icon" onClick={() => api.cancel(conn.id)} title={t.cancel}>{"\uf04d"}</button>
          : <button className="icon" onClick={() => run(where, orderBy)} title={t.refresh}>{"\uf021"}</button>}
        <button className="icon" onClick={() => onOpenScript(path[path.length - 1], build(w, o) + ";")} title={t.dfOpenSql}>{"\uf121"}</button>
        {/* largura fixa: o nome do perfil (Produção, Teste...) não muda o tamanho dos campos */}
        <span className="df-prof"><ProfileBadge conn={conn} /></span>
      </div>
      {/* com grid: o erro vai só para a faixa de baixo dele */}
      {err && !r && <div className="df-err">{err}</div>}
      {closed && !isConnected && (
        <div className="df-closed">
          <span>{"\uf127"} {t.dataConnClosed.replace("{0}", conn.name)}</span>
          <button className="primary" onClick={() => window.dispatchEvent(new CustomEvent("rustql:connect", { detail: conn.id }))}>{"\uf0c1"} {t.connect}</button>
        </div>
      )}
      <div className="data-grid">
        {busy && <RunOverlay solid={!r} connId={conn.id} mark={mark} onCancel={() => api.cancel(conn.id)} />}
        {r ? (
          <ResultGrid
            r={r}
            busy={busy}
            sql={sql}
            connId={conn.id}
            dialect={conn.driver}
            onFetchMore={() => void more()}
            onFetchAll={() => run(where, orderBy, null)}
            onServerSort={serverSort}
            onServerFilter={serverFilter}
            serverSort={parseOrder(orderBy)}
            serverFiltered={!!(where.trim() || orderBy.trim())}
            onRefresh={() => run(where, orderBy)}
            extError={err}
            onClearExtError={() => setErr(null)}
          />
        ) : null}
      </div>
    </div>
  );
}
