import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import Select from "../components/Select";
import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { t } from "../i18n";
import { ask, policyCheck } from "../components/Confirm";
import { policyOf } from "../profiles";
import Spinner from "../components/Spinner";
import { ColumnDef, DANGER, DdlOp, joinScript, ObjTarget, objectsApi, TypeInfo } from "./api";
import "./objects.css";

// linha do formulário (fora do componente: senão o React recria os inputs a cada tecla)
function F({ label, children }: { label?: string; children: React.ReactNode }) {
  return (
    <>
      <span className="f-label">{label}</span>
      <div className="f-field">{children}</div>
    </>
  );
}

const blankCol = (types: TypeInfo[], pk = false): ColumnDef => {
  const ty = types[0];
  return { name: "", data_type: ty?.name ?? "", params: ty?.default_params ?? "", suffix: null, nullable: !pk, default: null, pk, comment: null };
};

/** Tipo: lista do dialeto + parâmetros (n / p,s). */
export function TypeField({ types, col, onChange }: { types: TypeInfo[]; col: ColumnDef; onChange(p: Partial<ColumnDef>): void }) {
  const ty = types.find((x) => x.name.toLowerCase() === col.data_type.toLowerCase());
  return (
    <>
      <Select className="obj-type" value={ty?.name ?? col.data_type}
        onChange={(e) => {
          const n = types.find((x) => x.name === e.target.value);
          onChange({ data_type: e.target.value, params: n?.default_params ?? "" });
        }}>
        {!ty && col.data_type && <option value={col.data_type}>{col.data_type}</option>}
        {types.map((x) => <option key={x.name} value={x.name}>{x.name}{x.suffix ? ` ${x.suffix}` : ""}</option>)}
      </Select>
      <input className="obj-params" value={col.params} disabled={ty ? !ty.params : false} placeholder={ty?.params ?? ""}
        title={ty?.params ?? ""} spellCheck={false} onChange={(e) => onChange({ params: e.target.value })} />
    </>
  );
}

const nn = (s: string) => (s.trim() ? s : null);

interface Props {
  target: ObjTarget;
  onClose(): void;
  /** executou com sucesso (também parcial): o navegador recarrega os nós */
  onDone(): void;
  onOpenScript?(title: string, sql: string): void;
}

export default function ObjectDialog({ target, onClose, onDone, onOpenScript }: Props) {
  const { conn, action, schema } = target;
  const table = target.table ?? "";
  const drv = conn.driver;
  const isDb2 = drv === "db2i";
  const isLite = drv === "sqlite";
  const hasCascade = drv === "postgres" || isDb2;
  const danger = DANGER.includes(action);

  const [types, setTypes] = useState<TypeInfo[]>([]);
  const [name, setName] = useState(action === "createIndex" ? `ix_${table}`.slice(0, isDb2 ? 18 : 60) : "");
  const [sysName, setSysName] = useState("");
  const [text, setText] = useState("");
  const [cascade, setCascade] = useState(false);
  const [unique, setUnique] = useState(false);
  const [cols, setCols] = useState<ColumnDef[]>([]);
  const [one, setOne] = useState<ColumnDef>({ name: "", data_type: "", params: "", suffix: null, nullable: true, default: null, pk: false, comment: null });
  // índice: colunas da tabela e as escolhidas, na ordem do clique
  const [tableCols, setTableCols] = useState<string[] | null>(null);
  const [picked, setPicked] = useState<string[]>([]);

  const [stmts, setStmts] = useState<string[]>([]);
  const [genErr, setGenErr] = useState<string | null>(null);
  const [runErr, setRunErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (action !== "createTable" && action !== "addColumn") return;
    objectsApi.types(drv).then((ts) => {
      setTypes(ts);
      if (action === "createTable") setCols([{ ...blankCol(ts, true), name: "id", data_type: ts.find((x) => /^int/i.test(x.name))?.name ?? ts[0]?.name ?? "", params: "" }, blankCol(ts)]);
      else setOne(blankCol(ts));
    }, (e) => setGenErr(String(e)));
  }, [action, drv]);

  useEffect(() => {
    if (action !== "createIndex") return;
    api.children(conn.id, [...target.base, "tables", table, "columns"]).then(
      (r) => setTableCols(r.map((o) => o.name)),
      (e) => { setTableCols([]); setGenErr(String(e)); },
    );
  }, [action, conn.id, table, target.base]);

  const op = useMemo((): DdlOp => {
    switch (action) {
      case "createTable": return { op: "create_table", schema, name, columns: cols, system_name: nn(sysName), comment: nn(text) };
      case "createSchema": return { op: "create_schema", name };
      case "renameTable": return { op: "rename_table", schema, table, new_name: name };
      case "dropTable": return { op: "drop_table", schema, name: table, view: false, cascade };
      case "dropView": return { op: "drop_table", schema, name: table, view: true, cascade };
      case "truncate": return { op: "truncate", schema, table };
      case "addColumn": return { op: "add_column", schema, table, column: one };
      case "createIndex": return { op: "create_index", schema, table, name, columns: picked, unique };
      case "renameColumn": return { op: "rename_column", schema, table, column: target.column!, new_name: name };
      case "dropColumn": return { op: "drop_column", schema, table, column: target.column!, cascade };
      case "dropIndex": return { op: "drop_index", schema, table, name: target.index! };
    }
  }, [action, schema, table, name, cols, sysName, text, cascade, one, picked, unique, target.column, target.index]);

  // preview ao vivo: o backend gera o SQL exato que será executado
  useEffect(() => {
    let alive = true;
    const h = setTimeout(() => {
      objectsApi.script(conn.id, op).then(
        (r) => { if (alive) { setStmts(r); setGenErr(null); } },
        (e) => { if (alive) { setStmts([]); setGenErr(String(e)); } },
      );
    }, 120);
    return () => { alive = false; clearTimeout(h); };
  }, [conn.id, op]);

  const script = joinScript(stmts);
  const title = {
    createTable: t.objNewTable, createSchema: t.objNewSchema, renameTable: t.objRename, dropTable: t.objDrop,
    dropView: t.objDrop, truncate: t.objTruncate, addColumn: t.objNewColumn, createIndex: t.objNewIndex,
    renameColumn: t.objRenameColumn, dropColumn: t.objDropColumn, dropIndex: t.objDropIndex,
  }[action];
  const subject = action === "createSchema" ? conn.name : [schema, table || null, target.column ?? target.index ?? null].filter(Boolean).join(".") || conn.name;

  const copy = async () => {
    try { await writeText(script); setCopied(true); setTimeout(() => setCopied(false), 1500); } catch (e) { setRunErr(String(e)); }
  };

  const execute = async () => {
    if (!stmts.length) return;
    if (conn.read_only) return setRunErr(t.objReadOnly);
    // perfil com confirmação pergunta (já mostrando o script); sem perguntar, exclusões ainda confirmam
    if (policyOf(conn) !== "allow") {
      if (!(await policyCheck(conn, t.objConfirmProd + `\n\n${script}`))) return;
    } else if (danger && !(await ask(t.objConfirmDrop + `\n\n${script}`, true))) return;
    setBusy(true);
    setRunErr(null);
    let done = 0;
    try {
      for (const st of stmts) {
        await api.execute(conn.id, st, null);
        done++;
      }
      onDone();
      onClose();
    } catch (e) {
      setRunErr(stmts.length > 1
        ? `${t.objStmtFailed} ${done + 1}/${stmts.length}${done ? ` (${t.objPartial})` : ""}:\n${e}`
        : String(e));
      if (done) onDone();
    } finally {
      setBusy(false);
    }
  };

  const setCol = (i: number, p: Partial<ColumnDef>) => setCols((cs) => cs.map((c, j) => (j === i ? { ...c, ...p } : c)));
  const move = (i: number, d: number) => setCols((cs) => {
    const j = i + d;
    if (j < 0 || j >= cs.length) return cs;
    const n = [...cs];
    [n[i], n[j]] = [n[j], n[i]];
    return n;
  });

  const wideTable = action === "createTable";
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && !busy && onClose()}>
      <form className={"dialog wide obj-dialog" + (wideTable ? " obj-wide" : "")}
        onSubmit={(e) => { e.preventDefault(); execute(); }}
        onKeyDown={(e) => { if (e.key === "Escape" && !busy) onClose(); }}>
        <h3>{title}: <span className="muted">{subject}</span></h3>

        <div className="form">
          {(action === "createTable" || action === "createSchema" || action === "createIndex") && (
            <F label={t.objName}>
              <input className="grow" autoFocus value={name} spellCheck={false} onChange={(e) => setName(e.target.value)} />
              {action === "createIndex" && (
                <label className="check"><input type="checkbox" checked={unique} onChange={(e) => setUnique(e.target.checked)} />{t.objUnique}</label>
              )}
            </F>
          )}
          {action === "createTable" && isDb2 && (
            <F label={t.objSystemName}>
              <input className="obj-sys" value={sysName} maxLength={10} spellCheck={false} placeholder={t.objOptional}
                onChange={(e) => setSysName(e.target.value.toUpperCase())} />
            </F>
          )}
          {action === "createTable" && !isLite && (
            <F label={t.objText}>
              <input className="grow" value={text} maxLength={isDb2 ? 50 : undefined} placeholder={t.objOptional} onChange={(e) => setText(e.target.value)} />
            </F>
          )}
          {(action === "renameTable" || action === "renameColumn") && (
            <>
              <F label={action === "renameTable" ? t.objTable : t.objColumn}>
                <input className="grow" value={action === "renameTable" ? table : target.column} readOnly />
              </F>
              <F label={t.objNewName}>
                <input className="grow" autoFocus value={name} spellCheck={false} onChange={(e) => setName(e.target.value)} />
              </F>
            </>
          )}
          {(action === "dropTable" || action === "dropView" || action === "truncate") && (
            <F label={action === "dropView" ? t.objView : t.objTable}><input className="grow" value={table} readOnly /></F>
          )}
          {action === "dropColumn" && <F label={t.objColumn}><input className="grow" value={target.column} readOnly /></F>}
          {action === "dropIndex" && <F label={t.objIndex}><input className="grow" value={target.index} readOnly /></F>}
          {(action === "dropTable" || action === "dropView" || action === "dropColumn") && hasCascade && (
            <F>
              <label className="check"><input type="checkbox" checked={cascade} onChange={(e) => setCascade(e.target.checked)} />{t.objCascade}</label>
            </F>
          )}
          {action === "addColumn" && (
            <>
              <F label={t.objName}>
                <input className="grow" autoFocus value={one.name} spellCheck={false} onChange={(e) => setOne({ ...one, name: e.target.value })} />
              </F>
              <F label={t.objType}>
                <TypeField types={types} col={one} onChange={(p) => setOne({ ...one, ...p })} />
                <label className="check"><input type="checkbox" checked={one.nullable} onChange={(e) => setOne({ ...one, nullable: e.target.checked })} />{t.objNull}</label>
              </F>
              <F label={t.objDefault}>
                <input className="grow" value={one.default ?? ""} spellCheck={false} placeholder={t.objOptional} onChange={(e) => setOne({ ...one, default: nn(e.target.value) })} />
              </F>
              {!isLite && (
                <F label={t.objText}>
                  <input className="grow" value={one.comment ?? ""} placeholder={t.objOptional} onChange={(e) => setOne({ ...one, comment: nn(e.target.value) })} />
                </F>
              )}
            </>
          )}
          {action === "createIndex" && (
            <F label={t.objColumns}>
              <div className="obj-pick">
                {tableCols === null ? <Spinner size={11} /> : tableCols.map((c) => {
                  const i = picked.indexOf(c);
                  return (
                    <button type="button" key={c} className={i >= 0 ? "on" : ""}
                      onClick={() => setPicked((p) => (i >= 0 ? p.filter((x) => x !== c) : [...p, c]))}>
                      {i >= 0 && <span className="obj-ord">{i + 1}</span>}{c}
                    </button>
                  );
                })}
              </div>
            </F>
          )}
        </div>

        {action === "createSchema" && isDb2 && <div className="msg obj-warn">{t.objDb2Library}</div>}
        {action === "truncate" && isDb2 && <div className="msg obj-warn">{t.objDb2Truncate}</div>}

        {action === "createTable" && (
          <div className="obj-cols">
            <div className={"obj-row obj-head" + (isLite ? " lite" : "")}>
              <span>{t.objPk}</span><span>{t.objName}</span><span>{t.objType}</span><span>{t.objNull}</span>
              <span>{t.objDefault}</span>{!isLite && <span>{t.objText}</span>}<span />
            </div>
            <div className="obj-rows">
              {cols.map((c, i) => (
                <div key={i} className={"obj-row" + (isLite ? " lite" : "")}>
                  <span className="obj-c"><input type="checkbox" checked={c.pk} onChange={(e) => setCol(i, { pk: e.target.checked, nullable: e.target.checked ? false : c.nullable })} /></span>
                  <input value={c.name} spellCheck={false} onChange={(e) => setCol(i, { name: e.target.value })} />
                  <span className="obj-tf"><TypeField types={types} col={c} onChange={(p) => setCol(i, p)} /></span>
                  <span className="obj-c"><input type="checkbox" checked={c.nullable} disabled={c.pk} onChange={(e) => setCol(i, { nullable: e.target.checked })} /></span>
                  <input value={c.default ?? ""} spellCheck={false} onChange={(e) => setCol(i, { default: nn(e.target.value) })} />
                  {!isLite && <input value={c.comment ?? ""} maxLength={isDb2 ? 50 : undefined} onChange={(e) => setCol(i, { comment: nn(e.target.value) })} />}
                  <span className="obj-act">
                    <button type="button" className="icon" title={t.objMoveUp} disabled={i === 0} onClick={() => move(i, -1)}>{"\uf062"}</button>
                    <button type="button" className="icon" title={t.objMoveDown} disabled={i === cols.length - 1} onClick={() => move(i, 1)}>{"\uf063"}</button>
                    <button type="button" className="icon" title={t.objRemoveCol} onClick={() => setCols((cs) => cs.filter((_, j) => j !== i))}>{"\uf00d"}</button>
                  </span>
                </div>
              ))}
            </div>
            <div><button type="button" onClick={() => setCols((cs) => [...cs, blankCol(types)])}>{"\uf067"} {t.objAddCol}</button></div>
          </div>
        )}

        <div className="obj-script-head">{t.objScript}</div>
        <pre className={"obj-script" + (genErr ? " err" : "")}>{genErr ?? (script || " ")}</pre>
        {runErr && <div className="msg err">{runErr}</div>}
        {conn.read_only && !runErr && <div className="msg obj-warn">{t.objReadOnly}</div>}

        <div className="buttons">
          <button type="button" disabled={!script} onClick={copy}>{"\uf0c5"} {copied ? t.objCopied : t.objCopy}</button>
          <button type="button" disabled={!script || !onOpenScript}
            onClick={() => { onOpenScript?.(`${title}: ${subject}`, script); onClose(); }}>{"\uf121"} {t.objOpenEditor}</button>
          <span className="grow" />
          <button type="button" disabled={busy} onClick={onClose}>{t.cancel}</button>
          <button type="submit" className={danger ? "danger" : "primary"} disabled={busy || !stmts.length || !!genErr || conn.read_only}>
            {busy ? <><Spinner size={11} /> {t.objExecuting}</> : <>{"\uf04b"} {t.objExecute}</>}
          </button>
        </div>
      </form>
    </div>
  );
}
