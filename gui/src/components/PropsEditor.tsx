import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { useEffect, useMemo, useRef, useState } from "react";
import { ConnectionConfig } from "../api";
import { Entity, humanSize } from "../entity/api";
import { t, pl } from "../i18n";
import { DdlOp, joinScript, objectsApi } from "../objects/api";
import { policyOf } from "../profiles";
import { policyCheck } from "./Confirm";
import Select from "./Select";
import Spinner from "./Spinner";
import { toast } from "./Toast";

// Propriedades da tabela: duplo clique numa propriedade editável abre o campo (ou a
// lista de opções). As mudanças ficam pendentes, com o script embaixo, até "Aplicar".

interface Editable {
  /** chave da propriedade (name = nome da tabela) */
  key: string;
  label: string;
  /** opções fixas (lista); sem opções = texto livre */
  options?: string[];
  max?: number;
  hint?: string;
}

const MYSQL_ENGINES = ["InnoDB", "MyISAM", "MEMORY", "ARCHIVE", "CSV", "Aria"];

function editables(drv: string, isView: boolean): Editable[] {
  if (isView) return [];
  const out: Editable[] = [{ key: "name", label: t.entName, hint: drv === "db2i" ? t.peDb2Rename : undefined }];
  if (drv !== "sqlite") out.push({ key: "comment", label: t.entProp.comment ?? "comment", max: drv === "db2i" ? 50 : undefined });
  if (drv === "db2i") out.push({ key: "long_comment", label: t.entProp.long_comment ?? "long_comment", max: 2000 });
  if (drv === "mysql" || drv === "mariadb") {
    out.push({ key: "engine", label: t.entProp.engine ?? "engine", options: MYSQL_ENGINES });
    out.push({ key: "collation", label: t.entProp.collation ?? "collation" });
  }
  if (drv === "postgres") out.push({ key: "owner", label: t.entProp.owner ?? "owner" });
  return out;
}

/** nome como o banco vai gravar (Db2 maiúsculo, PG minúsculo quando é identificador comum) */
export function normName(drv: string, s: string): string {
  const v = s.trim();
  if (drv === "db2i" && /^[A-Za-z#@$][A-Za-z0-9_#@$]*$/.test(v)) return v.toUpperCase();
  if (drv === "postgres" && /^[A-Za-z_][A-Za-z0-9_$]*$/.test(v)) return v.toLowerCase();
  return v;
}

/** R1: aplicou só parte (MySQL/Db2, sem transação): pendências que não rodaram e o
 *  erro. Fora do componente porque recarregar a entidade desmonta o editor. `seen`: a
 *  entidade recarregada que já usou (o StrictMode roda o efeito duas vezes ao montar). */
const leftovers = new Map<string, { pend: Record<string, string>; err: string; seen?: Entity }>();

interface Props {
  conn: ConnectionConfig;
  ent: Entity;
  path: string[];
  onApplied(): void;
  /** a tabela foi renomeada: caminho novo para a aba */
  onRenamed(path: string[]): void;
}

export default function PropsEditor({ conn, ent, path, onApplied, onRenamed }: Props) {
  const drv = conn.driver;
  const isView = ent.kind === "view";
  const ed = useMemo(() => editables(drv, isView), [drv, isView]);
  const canEdit = !conn.read_only;
  const orig = useMemo(() => {
    const m: Record<string, string> = { name: ent.name };
    for (const [k, v] of ent.properties) m[k] = v ?? "";
    return m;
  }, [ent]);
  const [pend, setPend] = useState<Record<string, string>>({});
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [stmts, setStmts] = useState<string[]>([]);
  /** instruções de cada operação (mesma ordem de `ops`) */
  const [opStmts, setOpStmts] = useState<string[][]>([]);
  const [genErr, setGenErr] = useState<string | null>(null);
  const [runErr, setRunErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement | HTMLTextAreaElement>(null);

  const stashKey = `${conn.id}\u0000${ent.schema ?? ""}\u0000${ent.name}`;
  useEffect(() => {
    setEditing(null);
    let p = leftovers.get(stashKey);
    if (p?.seen && p.seen !== ent) { leftovers.delete(stashKey); p = undefined; }
    if (p) p.seen = ent;
    setPend(p ? { ...p.pend } : {});
    setRunErr(p ? p.err : null);
  }, [ent]); // eslint-disable-line react-hooks/exhaustive-deps

  const schema = ent.schema ?? null;
  // opKeys: a propriedade de cada operação
  const [ops, opKeys] = useMemo((): [DdlOp[], string[]] => {
    const out: DdlOp[] = [];
    const keys: string[] = [];
    // propriedades antes do nome (depois de renomear o nome antigo não existe mais)
    for (const [k, v] of Object.entries(pend)) {
      if (k === "name") continue;
      out.push({ op: "set_table_prop", schema, table: ent.name, prop: k, value: v.trim() || null });
      keys.push(k);
    }
    if (pend.name !== undefined) { out.push({ op: "rename_table", schema, table: ent.name, new_name: pend.name }); keys.push("name"); }
    return [out, keys];
  }, [pend, schema, ent.name]);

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
    }, 120);
    return () => { alive = false; clearTimeout(h); };
  }, [conn.id, ops]);

  const start = (k: string) => {
    if (!canEdit || !ed.some((e) => e.key === k)) return;
    setEditing(k);
    setDraft(pend[k] ?? orig[k] ?? "");
    requestAnimationFrame(() => { input.current?.focus(); (input.current as HTMLInputElement | null)?.select?.(); });
  };
  const commit = (k: string, v: string) => {
    setEditing(null);
    setPend((p) => {
      const n = { ...p };
      if (v.trim() === (orig[k] ?? "").trim()) delete n[k]; else n[k] = v;
      return n;
    });
  };

  const apply = async () => {
    if (!stmts.length || busy) return;
    if (policyOf(conn) !== "allow" && !(await policyCheck(conn, t.objConfirmProd + `\n\n${joinScript(stmts)}`))) return;
    setBusy(true);
    setRunErr(null);
    leftovers.delete(stashKey);
    // R1: o backend roda numa transação (PG/SQLite/SQL Server) ou para no 1º erro
    // (MySQL/Db2, `ScriptRun.done` = quantas ficaram gravadas); o erro sempre aparece e
    // o que não rodou continua pendente
    const per = opStmts, keys = opKeys, all = pend;
    try {
      const r = await objectsApi.apply(conn.id, stmts);
      if (!r.error) {
        toast(t.peApplied);
        if (all.name !== undefined) onRenamed([...path.slice(0, -1), normName(drv, all.name)]);
        else onApplied();
      } else if (!r.done) {
        setRunErr(r.error);
      } else {
        // parte aplicada: as operações que rodaram inteiras saem das pendências
        let n = 0;
        const left: Record<string, string> = {};
        per.forEach((s, i) => { n += s.length; if (n > r.done && all[keys[i]] !== undefined) left[keys[i]] = all[keys[i]]; });
        leftovers.set(stashKey, { pend: left, err: `${r.error}\n(${t.objPartial})` });
        onApplied();
      }
    } catch (e) {
      setRunErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  // linhas: nome, schema, propriedades do catálogo; editáveis ausentes aparecem vazias
  const rows: { key: string; label: string; value: string }[] = [{ key: "name", label: t.entName, value: ent.name }];
  if (ent.schema) rows.push({ key: "schema", label: "Schema", value: ent.schema });
  for (const [k, v] of ent.properties) rows.push({ key: k, label: t.entProp[k] ?? k, value: k === "size" ? humanSize(v ?? "") : v ?? "" });
  for (const e of ed) if (!rows.some((r) => r.key === e.key)) rows.splice(e.key === "comment" ? 2 + (ent.schema ? 1 : 0) : rows.length, 0, { key: e.key, label: e.label, value: "" });

  const script = joinScript(stmts);
  return (
    <div className="ce pe">
      <table className="grid ent-grid pe-grid">
        <thead><tr><th>{t.entName}</th><th>{t.entValue}</th></tr></thead>
        <tbody>
          {rows.map((r) => {
            const e = ed.find((x) => x.key === r.key);
            const changed = pend[r.key] !== undefined;
            const shown = changed ? pend[r.key] : r.value;
            return (
              <tr key={r.key} className={(e && canEdit ? "pe-edit" : "") + (changed ? " pe-chg" : "")}
                onDoubleClick={() => start(r.key)} title={e && canEdit ? e.hint ?? t.peHint : undefined}>
                <td>{r.label}{e && canEdit && <span className="pe-pen">{"\uf040"}</span>}</td>
                <td>
                  {editing === r.key ? (
                    e?.options ? (
                      <Select value={draft} onChange={(ev) => commit(r.key, ev.target.value)}>
                        {!e.options.some((o) => o.toLowerCase() === draft.toLowerCase()) && draft && <option value={draft}>{draft}</option>}
                        {e.options.map((o) => <option key={o} value={o}>{o}</option>)}
                      </Select>
                    ) : e?.max && e.max > 100 ? (
                      <textarea ref={input as React.RefObject<HTMLTextAreaElement>} className="pe-input" rows={3} value={draft} maxLength={e.max}
                        onChange={(ev) => setDraft(ev.target.value)} onBlur={() => commit(r.key, draft)}
                        onKeyDown={(ev) => {
                          if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); commit(r.key, draft); }
                          else if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); setEditing(null); }
                        }} />
                    ) : (
                      <input ref={input as React.RefObject<HTMLInputElement>} className="pe-input" value={draft} maxLength={e?.max} spellCheck={false}
                        onChange={(ev) => setDraft(ev.target.value)} onBlur={() => commit(r.key, draft)}
                        onKeyDown={(ev) => {
                          if (ev.key === "Enter") { ev.preventDefault(); commit(r.key, draft); }
                          else if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); setEditing(null); }
                        }} />
                    )
                  ) : (
                    <span className={shown ? "" : "muted"}>{shown || (e && canEdit ? t.peEmpty : "")}</span>
                  )}
                  {editing === r.key && e?.max && <span className="muted small pe-max">{draft.length}/{e.max}</span>}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {(ops.length > 0 || runErr) && (
        <>
          <div className="ce-bar">
            <span className="ce-count">{pl(ops.length, t.ceChanges, t.ceChanges1).replace("{0}", String(ops.length))}</span>
            <span className="grow" />
            <button type="button" disabled={busy} onClick={() => { setPend({}); setRunErr(null); }}>{t.ceDiscard}</button>
            <button type="button" className="primary" disabled={!stmts.length || !!genErr || busy} onClick={apply}>
              {busy ? <><Spinner size={11} /> {t.objExecuting}</> : <>{"\uf00c"} {t.ceApply}</>}
            </button>
          </div>
          <div className="ce-script">
            <div className="ce-script-head">
              <span>{t.objScript}</span>
              <button type="button" className="icon" title={t.objCopy} disabled={!script} onClick={() => writeText(script).then(() => toast(t.objCopied), () => {})}>{"\uf0c5"}</button>
            </div>
            {runErr && <div className="msg err">{runErr}</div>}
            <pre className={"obj-script" + (genErr ? " err" : "")}>{genErr ?? (script || " ")}</pre>
          </div>
        </>
      )}
    </div>
  );
}
