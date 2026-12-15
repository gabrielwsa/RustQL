import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { useEffect, useMemo, useState } from "react";
import { ConnectionConfig } from "../api";
import { Entity, EntityColumn } from "../entity/api";
import { t, pl } from "../i18n";
import { ColumnDef, DdlOp, joinScript, objectsApi, TypeInfo } from "../objects/api";
import { TypeField } from "../objects/ObjectDialog";
import { policyOf } from "../profiles";
import { ask, policyCheck } from "./Confirm";
import Spinner from "./Spinner";
import { toast } from "./Toast";

// Estrutura da tabela editável: renomear, tipo/tamanho, nulo, padrão e comentário das
// colunas existentes, colunas novas e exclusão. Nada vai ao banco até "Aplicar"; o script
// gerado (core::ddlgen) fica visível embaixo.

interface Row {
  key: string;
  /** como está no banco (null = coluna nova) */
  orig: ColumnDef | null;
  cur: ColumnDef;
  drop: boolean;
  /** tipo cru do catálogo e `extra` do MySQL (para o ALTER manter) */
  rawType?: string;
  extra?: string | null;
  charset?: string | null;
  collation?: string | null;
  genExpr?: string | null;
  pk: boolean;
}

/** `VARCHAR(50) CCSID 37` -> VARCHAR / 50 / CCSID 37; `character varying(50)` -> ... */
// nomes longos do PostgreSQL (format_type) -> nomes da lista de tipos
const PG_ALIAS: Record<string, string> = {
  "character varying": "varchar", character: "char", "timestamp without time zone": "timestamp",
  "timestamp with time zone": "timestamptz", "time without time zone": "time",
};

function parseType(s: string, driver: string): { data_type: string; params: string; suffix: string | null } {
  const m = /^\s*([^(]+?)\s*(?:\(([^)]*)\)\s*(.*))?$/.exec(s);
  if (!m) return { data_type: s, params: "", suffix: null };
  let name = m[1].trim(), suffix = (m[3] ?? "").trim() || null;
  if (driver === "postgres") {
    // timestamp(3) without time zone: o complemento faz parte do nome
    const full = suffix ? `${name} ${suffix}` : name;
    if (PG_ALIAS[full.toLowerCase()]) { name = PG_ALIAS[full.toLowerCase()]; suffix = null; }
    else if (PG_ALIAS[name.toLowerCase()]) name = PG_ALIAS[name.toLowerCase()];
  }
  return { data_type: name, params: (m[2] ?? "").replace(/\s+/g, ""), suffix };
}

/** MySQL devolve o padrão de texto sem aspas: põe aspas para virar SQL válido */
function sqlDefault(driver: string, v: string | null, extra: string | null | undefined): string | null {
  if (v == null) return null;
  if (driver !== "mysql" && driver !== "mariadb") return v;
  if (/^(NULL|-?\d+(\.\d+)?|'.*'|b'[01]*'|0x[0-9a-f]+)$/i.test(v) || /DEFAULT_GENERATED/i.test(extra ?? "") || /^current_timestamp/i.test(v)) return v;
  // MySQL lê \ como escape dentro de '...': dobra para o valor ficar igual
  return `'${v.replace(/\\/g, "\\\\").replace(/'/g, "''")}'`;
}

function fromEntity(c: EntityColumn, driver: string): Row {
  const p = parseType(c.data_type, driver);
  // Db2 for i: o comentário pode vir com o nome de sistema "[XXXX]" no fim (só exibição)
  const comment = driver === "db2i" && c.comment ? c.comment.replace(/\s*\[[A-Z0-9_#@$]+\]$/, "") || null : c.comment;
  const def: ColumnDef = {
    name: c.name, data_type: p.data_type, params: p.params, suffix: p.suffix,
    nullable: c.nullable, default: sqlDefault(driver, c.default, c.extra), pk: false, comment,
  };
  return { key: c.name, orig: def, cur: { ...def }, drop: false, rawType: c.data_type, extra: c.extra ?? null, pk: c.pk,
    charset: c.charset ?? null, collation: c.collation ?? null, genExpr: c.generation_expr ?? null };
}

const same = (a: ColumnDef, b: ColumnDef) =>
  a.name.trim() === b.name && a.data_type.trim().toLowerCase() === b.data_type.trim().toLowerCase()
  && a.params.replace(/\s/g, "") === b.params.replace(/\s/g, "") && (a.suffix ?? "") === (b.suffix ?? "")
  && a.nullable === b.nullable && (a.default?.trim() || null) === (b.default?.trim() || null)
  && (a.comment?.trim() || null) === (b.comment?.trim() || null);

const nn = (s: string) => (s.trim() ? s : null);

/** N4: aplicou só parte (MySQL/Db2, sem transação): as pendências que não rodaram e o erro.
 *  Fora do componente: recarregar a entidade desmonta o editor (EntityEditor mostra
 *  "carregando"), e um ref perderia tudo. Chave: conexão + schema + tabela. */
const leftovers = new Map<string, { rows: Row[]; keys: Set<string>; err: string; seen?: Entity }>();

interface Props {
  conn: ConnectionConfig;
  ent: Entity;
  /** recarregar a entidade depois de aplicar */
  onApplied(): void;
}

export default function ColumnsEditor({ conn, ent, onApplied }: Props) {
  const drv = conn.driver;
  const isLite = drv === "sqlite";
  const isDb2 = drv === "db2i";
  const [types, setTypes] = useState<TypeInfo[]>([]);
  const [rows, setRows] = useState<Row[]>([]);
  const [stmts, setStmts] = useState<string[]>([]);
  const [genErr, setGenErr] = useState<string | null>(null);
  const [runErr, setRunErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** instruções de cada operação (mesma ordem de `ops`) */
  const [opStmts, setOpStmts] = useState<string[][]>([]);
  // aplicou só parte (sem transação): ao recarregar, as pendências que não rodaram
  // voltam por cima da estrutura nova, com o erro
  const stashKey = `${conn.id}\u0000${ent.schema ?? ""}\u0000${ent.name}`;

  useEffect(() => { objectsApi.types(drv).then(setTypes, () => setTypes([])); }, [drv]);
  useEffect(() => {
    const fresh = ent.columns.map((c) => fromEntity(c, drv));
    let p = leftovers.get(stashKey);
    // R1: vale para a PRIMEIRA entidade recarregada depois do apply. Não apaga ao usar:
    // o StrictMode (dev) roda o efeito duas vezes ao montar e a 2ª vez achava o mapa
    // vazio (pendência e erro sumiam). Uma recarga seguinte (outra entidade) descarta.
    if (p?.seen && p.seen !== ent) { leftovers.delete(stashKey); p = undefined; }
    if (!p) { setRows(fresh); setRunErr(null); return; }
    p.seen = ent;
    // pela coluna de origem; ou pelo nome novo (o RENAME rodou e o resto da alteração não)
    const out = fresh.map((f) => {
      const o = p.rows.find((r) => r.orig && p.keys.has(r.key) && r.orig.name === f.orig!.name)
        ?? p.rows.find((r) => r.orig && !r.drop && p.keys.has(r.key) && r.cur.name === f.orig!.name);
      return o ? { ...f, cur: o.drop ? f.cur : { ...o.cur }, drop: o.drop } : f;
    });
    for (const r of p.rows) if (!r.orig && p.keys.has(r.key)) out.push(r);
    setRows(out);
    setRunErr(p.err);
  }, [ent, drv]); // eslint-disable-line react-hooks/exhaustive-deps

  const schema = ent.schema ?? null;
  const table = ent.name;

  // operações na ordem: excluir, alterar, adicionar (opKeys: a linha de cada uma)
  const [ops, opKeys] = useMemo((): [DdlOp[], string[]] => {
    const out: DdlOp[] = [];
    const keys: string[] = [];
    for (const r of rows) if (r.orig && r.drop) { out.push({ op: "drop_column", schema, table, column: r.orig.name, cascade: false }); keys.push(r.key); }
    for (const r of rows) if (r.orig && !r.drop && !same(r.cur, r.orig)) {
      out.push({ op: "alter_column", schema, table, from: r.orig, to: r.cur, from_type: r.rawType ?? null, extra: r.extra ?? null,
        from_charset: r.charset ?? null, from_collation: r.collation ?? null, generation_expr: r.genExpr ?? null });
      keys.push(r.key);
    }
    for (const r of rows) if (!r.orig && !r.drop && r.cur.name.trim()) { out.push({ op: "add_column", schema, table, column: r.cur }); keys.push(r.key); }
    return [out, keys];
  }, [rows, schema, table]);

  // script ao vivo
  useEffect(() => {
    if (!ops.length) { setStmts([]); setOpStmts([]); setGenErr(null); return; }
    let alive = true;
    const h = setTimeout(async () => {
      try {
        const per: string[][] = [];
        for (const op of ops) per.push(await objectsApi.script(conn.id, op));
        if (alive) { setStmts(per.flat()); setOpStmts(per); setGenErr(null); }
      } catch (e) {
        if (alive) { setStmts([]); setOpStmts([]); setGenErr(String(e)); }
      }
    }, 150);
    return () => { alive = false; clearTimeout(h); };
  }, [conn.id, ops]);

  const set = (i: number, p: Partial<ColumnDef>) => setRows((rs) => rs.map((r, j) => {
    if (j !== i) return r;
    const cur = { ...r.cur, ...p };
    // trocou o tipo: o complemento do catálogo (CCSID ...) só vale para o tipo original
    if (p.data_type !== undefined && r.orig && p.data_type.toLowerCase() !== r.orig.data_type.toLowerCase()) cur.suffix = null;
    if (p.data_type !== undefined && r.orig && p.data_type.toLowerCase() === r.orig.data_type.toLowerCase()) cur.suffix = r.orig.suffix ?? null;
    return { ...r, cur };
  }));
  const addRow = () => {
    // B6: coluna nova nasce texto (aceita padrão numérico ou texto), não integer
    const ty = types.find((x) => x.name.toLowerCase() === (isLite ? "text" : "varchar")) ?? types[0];
    setRows((rs) => [...rs, {
      key: `new-${Date.now()}`, orig: null, drop: false, pk: false,
      cur: { name: "", data_type: ty?.name ?? "", params: ty?.default_params ?? "", suffix: null, nullable: true, default: null, pk: false, comment: null },
    }]);
  };
  const toggleDrop = (i: number) => setRows((rs) => (rs[i].orig ? rs.map((r, j) => (j === i ? { ...r, drop: !r.drop } : r)) : rs.filter((_, j) => j !== i)));
  const discard = () => { leftovers.delete(stashKey); setRows(ent.columns.map((c) => fromEntity(c, drv))); setRunErr(null); };

  const script = joinScript(stmts);
  const dirty = ops.length > 0;

  const apply = async () => {
    if (!stmts.length || busy) return;
    if (conn.read_only) return setRunErr(t.objReadOnly);
    const drops = rows.some((r) => r.orig && r.drop);
    // MySQL/MariaDB: DDL não volta atrás (cada ALTER grava na hora, sem transação)
    const myNote = drv === "mysql" || drv === "mariadb" ? `\n\n${t.ceMyNoTx}` : "";
    if (policyOf(conn) !== "allow") {
      if (!(await policyCheck(conn, t.objConfirmProd + myNote + `\n\n${script}`))) return;
    } else if (drops && !(await ask(t.objConfirmDrop + myNote + `\n\n${script}`, true))) return;
    setBusy(true);
    setRunErr(null);
    leftovers.delete(stashKey);
    // B5: o backend roda numa transação (PG/SQLite/SQL Server) ou para no 1º erro
    // (MySQL/Db2); o erro sempre aparece e o que não rodou continua pendente
    const run = stmts, per = opStmts, keys = opKeys;
    try {
      const r = await objectsApi.apply(conn.id, run);
      if (!r.error) {
        toast(t.ceApplied.replace("{0}", String(r.done)) + (r.in_user_tx ? ` (${t.geInUserTx})` : ""));
        onApplied();
      } else if (!r.done) {
        setRunErr(r.error);
      } else {
        // parte aplicada: operações que rodaram inteiras saem das pendências
        let n = 0;
        const left = new Set<string>();
        per.forEach((s, i) => { n += s.length; if (n > r.done) left.add(keys[i]); });
        leftovers.set(stashKey, { rows, keys: left, err: `${r.error}\n(${t.objPartial})` });
        onApplied();
      }
    } catch (e) {
      setRunErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ce">
      <div className={"ce-row ce-head" + (isLite ? " lite" : "")}>
        <span>#</span><span>{t.objName}</span><span>{t.objType}</span><span>{t.objNull}</span>
        <span>{t.objDefault}</span>{!isLite && <span>{t.objText}</span>}<span />
      </div>
      <div className="ce-rows"
        onKeyDown={(e) => { if (e.key === "s" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); apply(); } }}>
        {rows.map((r, i) => {
          const st = r.drop ? " drop" : !r.orig ? " new" : !same(r.cur, r.orig) ? " chg" : "";
          const ch = (k: keyof ColumnDef) => (r.orig && !r.drop && String(r.cur[k] ?? "") !== String(r.orig[k] ?? "") ? " ce-f-chg" : "");
          return (
            <div key={r.key} className={"ce-row" + st + (isLite ? " lite" : "")}>
              <span className="ce-n">{r.pk ? <span className="ent-pk" title="PK">{"\uf084"}</span> : i + 1}</span>
              <input className={ch("name")} value={r.cur.name} spellCheck={false} disabled={r.drop || (isDb2 && !!r.orig)}
                title={isDb2 && r.orig ? t.ceDb2NoRename : undefined} placeholder={t.ceNewName}
                autoFocus={!r.orig && i === rows.length - 1} onChange={(e) => set(i, { name: e.target.value })} />
              <span className={"obj-tf" + ch("params") + ch("data_type")}>
                <TypeField types={types} col={r.cur} onChange={(p) => set(i, p)} />
                {r.cur.suffix && <span className="ce-sfx muted" title={r.cur.suffix}>{r.cur.suffix}</span>}
              </span>
              <span className={"ce-c" + ch("nullable")}><input type="checkbox" checked={r.cur.nullable} disabled={r.drop || r.pk} onChange={(e) => set(i, { nullable: e.target.checked })} /></span>
              <input className={ch("default")} value={r.cur.default ?? ""} spellCheck={false} disabled={r.drop} onChange={(e) => set(i, { default: nn(e.target.value) })} />
              {!isLite && <input className={ch("comment")} value={r.cur.comment ?? ""} maxLength={isDb2 ? 50 : undefined} disabled={r.drop} onChange={(e) => set(i, { comment: nn(e.target.value) })} />}
              <span className="ce-act">
                {r.orig && !same(r.cur, r.orig) && !r.drop && (
                  <button type="button" className="icon" title={t.ceUndoRow} onClick={() => setRows((rs) => rs.map((x, j) => (j === i ? { ...x, cur: { ...x.orig! } } : x)))}>{"\uf0e2"}</button>
                )}
                <button type="button" className={"icon" + (r.drop ? "" : " danger")} title={r.drop ? t.ceUndoDrop : t.objRemoveCol} onClick={() => toggleDrop(i)}>
                  {r.drop ? "\uf0e2" : "\uf1f8"}
                </button>
              </span>
            </div>
          );
        })}
      </div>
      <div className="ce-bar">
        <button type="button" onClick={addRow} disabled={!types.length}>{"\uf067"} {t.objAddCol}</button>
        {isDb2 && <span className="muted small">{t.ceDb2Note}</span>}
        <span className="grow" />
        {dirty && <span className="ce-count">{pl(ops.length, t.ceChanges, t.ceChanges1).replace("{0}", String(ops.length))}</span>}
        <button type="button" disabled={!dirty || busy} onClick={discard}>{t.ceDiscard}</button>
        <button type="button" className="primary" disabled={!stmts.length || !!genErr || busy || conn.read_only} onClick={apply} title="Ctrl+S">
          {busy ? <><Spinner size={11} /> {t.objExecuting}</> : <>{"\uf00c"} {t.ceApply}</>}
        </button>
      </div>
      {(dirty || runErr) && (
        <div className="ce-script">
          <div className="ce-script-head">
            <span>{t.objScript}</span>
            <button type="button" className="icon" title={t.objCopy} disabled={!script} onClick={() => writeText(script).then(() => toast(t.objCopied), () => {})}>{"\uf0c5"}</button>
          </div>
          {runErr && <div className="msg err">{runErr}</div>}
          <pre className={"obj-script" + (genErr ? " err" : "")}>{genErr ?? (script || " ")}</pre>
        </div>
      )}
    </div>
  );
}
