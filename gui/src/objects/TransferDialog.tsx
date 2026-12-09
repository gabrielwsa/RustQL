import { invoke } from "@tauri-apps/api/core";
import Select from "../components/Select";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { api, ConnectionConfig, DbObject, isConfirmWrite, qualifiedName } from "../api";
import { exportResult, ExportFormat } from "../grid/view";
import { t, pl } from "../i18n";
import { confirmWriteFilter, policyCheck } from "../components/Confirm";
import { policyOf, profileOf } from "../profiles";
import Spinner from "../components/Spinner";
import { fmtMs } from "../components/ResultGrid";
import { ddlSupported, splitPath } from "./api";
import "./objects.css";

// Exportar tabela/view: para arquivo (CSV, JSON, SQL, Markdown, XLSX) ou para outro banco.
// Banco: cria a tabela no destino com os tipos convertidos (editáveis) ou usa uma que já existe,
// e copia as linhas em lotes, com progresso e cancelamento. Backend: src-tauri/src/transfer.rs (banco)
// e export.rs (arquivo, reexecutando o SELECT da tabela).

type Mode = "create" | "append" | "replace";
type Kind = "file" | "db";
const FORMATS: { f: ExportFormat; label: string; ext: string }[] = [
  { f: "csv", label: "CSV", ext: "csv" },
  { f: "xlsx", label: "Excel (XLSX)", ext: "xlsx" },
  { f: "json", label: "JSON", ext: "json" },
  { f: "sql", label: "SQL INSERT", ext: "sql" },
  { f: "markdown", label: "Markdown", ext: "md" },
];
interface MapCol { src_name: string; src_type: string; dst_name: string; dst_type: string; nullable: boolean; pk: boolean; skip: boolean }
interface Plan { columns: MapCol[]; order: string[]; total: number | null; warnings: string[]; journal: "na" | "yes" | "no" | "unknown" }
interface Report { rows: number; elapsed_ms: number; created: boolean; transactional: boolean }

function F({ label, children }: { label?: string; children: React.ReactNode }) {
  return (
    <>
      <span className="f-label">{label}</span>
      <div className="f-field">{children}</div>
    </>
  );
}

interface Props {
  source: { conn: ConnectionConfig; path: string[] };
  conns: ConnectionConfig[];
  connected: Map<string, string>;
  onClose(): void;
  /** copiou: o navegador recarrega a conexão de destino */
  onDone(dstId: string): void;
}

export default function TransferDialog({ source, conns, connected, onClose, onDone }: Props) {
  const src = source.conn;
  const srcSplit = splitPath(src, source.path);
  const srcName = source.path[source.path.length - 1];
  const targets = conns.filter((c) => connected.has(c.id) && ddlSupported(c.driver));

  const [kind, setKind] = useState<Kind>("file");
  const [fmt, setFmt] = useState<ExportFormat>("csv");
  const [fileMsg, setFileMsg] = useState<string | null>(null);
  const [dstId, setDstId] = useState(() => (targets.find((c) => c.id !== src.id) ?? targets[0])?.id ?? "");
  const dst = conns.find((c) => c.id === dstId) ?? null;
  const [schemas, setSchemas] = useState<string[]>([]);
  const [schema, setSchema] = useState("");
  const [mode, setMode] = useState<Mode>("create");
  const [name, setName] = useState(srcName);
  const [sysName, setSysName] = useState("");
  const [tables, setTables] = useState<string[]>([]);
  const [filter, setFilter] = useState("");
  // WHERE conferido no backend (B9): só o que passou vai ao plano/cópia/arquivo
  const [filterOk, setFilterOk] = useState("");
  const [filterErr, setFilterErr] = useState<string | null>(null);
  // N2: WHERE que o classificador marca como escrita (setval...) não roda sozinho no plano
  // (COUNT): só depois de confirmar (`writeOk` = o filtro confirmado)
  const [filterWrite, setFilterWrite] = useState(false);
  const [writeOk, setWriteOk] = useState<string | null>(null);
  // padrão: sempre com transação; sem transação só se o usuário marcar (IBM i sem journal)
  const [noTx, setNoTx] = useState(false);
  const [plan, setPlan] = useState<Plan | null>(null);
  const [cols, setCols] = useState<MapCol[]>([]);
  const [planErr, setPlanErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [script, setScript] = useState<string[] | null>(null);
  const [showScript, setShowScript] = useState(false);
  const [run, setRun] = useState<{ job: string; done: number; t0: number } | null>(null);
  const [report, setReport] = useState<Report | null>(null);
  // erro da execução, com a aba onde aconteceu (não vaza para a outra, B10)
  const [runErr, setRunErrK] = useState<{ k: Kind; m: string } | null>(null);
  const [, tick] = useState(0);

  const isLite = dst?.driver === "sqlite";
  const isDb2 = dst?.driver === "db2i";

  // schemas/bancos do destino (SQLite não tem)
  useEffect(() => {
    setSchemas([]);
    if (!dst || dst.driver === "sqlite") { setSchema(""); return; }
    let alive = true;
    api.children(dst.id, []).then((r: DbObject[]) => {
      if (!alive) return;
      const names = r.map((o) => o.name);
      setSchemas(names);
      // mesmo schema da origem se existir; senão o primeiro
      // mesmo nome da origem; senão public/o primeiro que não é do sistema
      const sys = /^(information_schema|pg_catalog|pg_toast|mysql|performance_schema|sys|q[a-z0-9]*|sysibm.*|syscat|sysstat|systools)$/i;
      const pick = names.find((n) => n.toLowerCase() === (srcSplit.schema ?? "").toLowerCase())
        ?? names.find((n) => n === "public") ?? names.find((n) => !sys.test(n)) ?? names[0] ?? "";
      setSchema((cur) => (cur && names.includes(cur) ? cur : pick));
    }, () => {});
    return () => { alive = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dstId]);

  // tabelas existentes (adicionar / substituir)
  useEffect(() => {
    if (!dst || mode === "create") return;
    let alive = true;
    const p = isLite ? ["tables"] : [schema, "tables"];
    if (!isLite && !schema) return;
    api.children(dst.id, p).then((r) => {
      if (!alive) return;
      const names = r.filter((o) => o.kind === "table").map((o) => o.name);
      setTables(names);
      setName((cur) => names.find((n) => n.toLowerCase() === cur.toLowerCase()) ?? names[0] ?? "");
    }, () => alive && setTables([]));
    return () => { alive = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dstId, schema, mode]);

  const target = useMemo(() => ({
    conn_id: dstId, schema: isLite ? null : schema || null, name: name.trim(), mode,
    system_name: isDb2 && mode === "create" && sysName.trim() ? sysName.trim() : null,
    no_tx: noTx,
  }), [dstId, schema, name, mode, sysName, isLite, isDb2, noTx]);
  // destino mudou: volta ao padrão (com transação)
  useEffect(() => setNoTx(false), [dstId, schema, mode, name]);
  // `confirmed`: o usuário confirmou o filtro que grava (o backend recusa com CONFIRM_WRITE| sem ele)
  const sourceReq = useMemo(() => ({ conn_id: src.id, path: source.path, filter: filterOk || null, confirmed: !!filterOk && writeOk === filterOk }), [src.id, source.path, filterOk, writeOk]);
  const checkFilter = (w: string) => invoke<void>("transfer_check_filter", { connId: src.id, filter: w || null });
  const srcTbl = qualifiedName(src.driver, source.path, src.properties);
  /** o SELECT com o filtro altera dados? (mesmo classificador do editor; erro = escrita) */
  const filterWrites = (w: string) => api.sqlReadOnly([`SELECT * FROM ${srcTbl} WHERE ${w}`], src.driver).then((ro) => !ro, () => true);
  // confere o WHERE enquanto digita; inválido ou ainda não conferido não roda nada
  useEffect(() => {
    const w = filter.trim();
    if (!w) { setFilterOk(""); setFilterErr(null); setFilterWrite(false); return; }
    let alive = true;
    const h = setTimeout(() => {
      checkFilter(w)
        .then(() => filterWrites(w))
        .then((wr) => { if (alive) { setFilterWrite(wr); setFilterOk(w); setFilterErr(null); } })
        .catch((e) => { if (alive) setFilterErr(String(e)); });
    }, 250);
    return () => { alive = false; clearTimeout(h); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filter, src.id]);
  const writeHeld = filterWrite && writeOk !== filterOk;
  const filterReady = filterOk === filter.trim() && !filterErr && !writeHeld;
  /** filtro que grava: perfil Bloquear recusa; senão pergunta (Produção) e libera o plano */
  const allowWrite = async (w: string) => {
    if (policyOf(src) === "block") { setFilterErr(`${t.policyBlocked} (${profileOf(src)?.name ?? ""})`); return false; }
    if (!(await confirmWriteFilter(src))) return false;
    setWriteOk(w);
    return true;
  };

  // plano: colunas e tipos sugeridos (recarrega quando muda o destino, o modo, a tabela ou o filtro)
  useEffect(() => {
    if (kind !== "db" || !dst || !target.name || !filterReady) { setPlan(null); setCols([]); return; }
    let alive = true;
    setLoading(true);
    setPlanErr(null);
    const h = setTimeout(() => {
      invoke<Plan>("transfer_plan", { source: sourceReq, target })
        .then((p) => { if (alive) { setPlan(p); setCols(p.columns); } })
        .catch((e) => {
          if (!alive) return;
          setPlan(null); setCols([]);
          // o backend achou escrita no filtro: mesmo aviso com o botão de confirmar
          if (isConfirmWrite(e)) setFilterWrite(true); else setPlanErr(String(e));
        })
        .finally(() => alive && setLoading(false));
    }, 350);
    return () => { alive = false; clearTimeout(h); };
    // nome da tabela nova não muda o plano (só no modo adicionar/substituir)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kind, dstId, schema, mode, mode === "create" ? "" : name, sourceReq, filterReady]);

  // script (CREATE + INSERT de exemplo)
  useEffect(() => {
    if (!cols.length || !target.name) { setScript(null); return; }
    let alive = true;
    const h = setTimeout(() => {
      invoke<string[]>("transfer_script", { target, columns: cols })
        .then((s) => alive && setScript(s))
        .catch((e) => alive && setScript([`-- ${String(e)}`]));
    }, 250);
    return () => { alive = false; clearTimeout(h); };
  }, [cols, target]);

  // progresso
  const runRef = useRef(run);
  runRef.current = run;
  useEffect(() => {
    const off = listen<{ job: string; done: number }>("transfer-progress", (e) => {
      if (runRef.current && e.payload.job === runRef.current.job) setRun({ ...runRef.current, done: e.payload.done });
    });
    return () => void off.then((f) => f());
  }, []);
  useEffect(() => {
    if (!run) return;
    const id = window.setInterval(() => tick((x) => x + 1), 200);
    return () => window.clearInterval(id);
  }, [!!run]); // eslint-disable-line react-hooks/exhaustive-deps

  const sameTable = dst?.id === src.id && (target.schema ?? "").toLowerCase() === (srcSplit.schema ?? "").toLowerCase()
    && target.name.toLowerCase() === srcName.toLowerCase();
  const scriptErr = script?.[0]?.startsWith("-- ") ? script[0].slice(3) : null;
  const journal = plan?.journal ?? "na";
  const canRun = !!dst && !!plan && cols.some((c) => !c.skip) && !!target.name && !sameTable && !scriptErr && !run && !report
    && (journal !== "no" || noTx) && filterReady;
  const setRunErr = (m: string | null) => setRunErrK(m == null ? null : { k: kind, m });

  const start = async () => {
    if (!dst || !plan || !canRun) return;
    // N13: substituir apaga as linhas que já estão no destino; a confirmação diz isso
    const tgt = `${target.schema ? target.schema + "." : ""}${target.name}`;
    if (!(await policyCheck(dst, mode === "replace" ? t.trConfirmReplace.replace("{0}", tgt) : t.trConfirm))) return;
    const job = `tr-${Date.now()}`;
    setRunErr(null);
    setRun({ job, done: 0, t0: performance.now() });
    try {
      const r = await invoke<Report>("transfer_run", { job, source: sourceReq, target, columns: cols, order: plan.order, total: plan.total });
      setReport(r);
      onDone(dst.id);
    } catch (e) {
      setRunErr(String(e));
      if (mode === "create") onDone(dst.id); // a tabela pode ter ficado criada
    } finally {
      setRun(null);
    }
  };
  // arquivo: reexecuta SELECT * da tabela (com o WHERE) e grava pelo backend
  const exportFile = async () => {
    const w0 = filter.trim();
    if (w0) {
      try { await checkFilter(w0); } catch (e) { setFilterErr(String(e)); return; }
      if (writeOk !== w0 && (await filterWrites(w0)) && !(await allowWrite(w0))) return;
    }
    const info = FORMATS.find((x) => x.f === fmt)!;
    const path = await save({ defaultPath: `${srcName.replace(/[^\w.-]+/g, "_")}.${info.ext}`, filters: [{ name: info.label, extensions: [info.ext] }] });
    if (!path) return;
    const tbl = srcTbl;
    // o WHERE vai separado: o backend confere (um pedaço só) antes de juntar
    const w = filter.trim();
    setRunErr(null);
    setFileMsg(null);
    setRun({ job: "", done: 0, t0: performance.now() });
    try {
      const go = (confirmed: boolean) => exportResult({ path, format: fmt, table: tbl, dialect: src.driver, columns: [], rows: [], rerun: { id: src.id, sql: `SELECT * FROM ${tbl}`, filter: w || null, confirmed } });
      let r;
      try { r = await go(!!w && writeOk === w); } catch (e) {
        if (!isConfirmWrite(e) || !w || !(await allowWrite(w))) throw e;
        r = await go(true);
      }
      setFileMsg(`${r.rows.toLocaleString()} ${pl(r.rows, t.gridExported, t.gridExported1)} ${path}`);
    } catch (e) {
      setRunErr(String(e));
    } finally {
      setRun(null);
    }
  };
  const cancel = () => { if (run) invoke("transfer_cancel", { job: run.job }); };
  const close = () => { if (!run) onClose(); };

  const setCol = (i: number, p: Partial<MapCol>) => setCols((cs) => cs.map((c, k) => (k === i ? { ...c, ...p } : c)));
  const total = plan?.total ?? null;
  const pct = run && total ? Math.min(100, (run.done / Math.max(1, total)) * 100) : null;
  const srcLabel = `${src.name} / ${srcSplit.schema ? srcSplit.schema + "." : ""}${srcName}`;

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="dialog obj-dialog tr-dialog" onKeyDown={(e) => { if (e.key === "Escape") close(); }}>
        <h3>{"\uf019"} {t.trTitle}: <span className="muted">{srcLabel}</span></h3>

        <div className="tr-kinds">
          <button type="button" className={"tr-kind" + (kind === "file" ? " on" : "")} disabled={!!run} onClick={() => setKind("file")}>
            {"\uf15b"} {t.trToFile}
          </button>
          <button type="button" className={"tr-kind" + (kind === "db" ? " on" : "")} disabled={!!run} onClick={() => setKind("db")}>
            {"\uf1c0"} {t.trToDb}
          </button>
        </div>

        {kind === "file" ? (
          <div className="form">
            <F label={t.gridFormat}>
              <div className="tr-modes">
                {FORMATS.map((x) => (
                  <button key={x.f} type="button" className={"tr-mode" + (fmt === x.f ? " on" : "")} disabled={!!run} onClick={() => setFmt(x.f)}>{x.label}</button>
                ))}
              </div>
            </F>
            <F label="WHERE">
              <input className="grow" value={filter} disabled={!!run} spellCheck={false} placeholder={t.trFilterPh}
                onChange={(e) => setFilter(e.target.value)} />
            </F>
          </div>
        ) : !targets.length ? (
          <p className="obj-warn">{t.trNoTargets}</p>
        ) : (
          <div className="form">
            <div className="f-section">{t.trDest}</div>
            <F label={t.trConn}>
              <Select className="grow" value={dstId} disabled={!!run} onChange={(e) => setDstId(e.target.value)}>
                {targets.map((c) => <option key={c.id} value={c.id}>{c.name}{c.id === src.id ? ` (${t.trSameConn})` : ""}</option>)}
              </Select>
            </F>
            {!isLite && (
              <F label={dst?.driver === "db2i" ? t.trLibrary : "Schema"}>
                <input className="grow" list="tr-schemas" value={schema} disabled={!!run} spellCheck={false}
                  onChange={(e) => setSchema(e.target.value)} />
                <datalist id="tr-schemas">{schemas.map((s) => <option key={s} value={s} />)}</datalist>
              </F>
            )}
            <F label={t.trMode}>
              <div className="tr-modes">
                {(["create", "append", "replace"] as Mode[]).map((m) => (
                  <button key={m} type="button" className={"tr-mode" + (mode === m ? " on" : "")} disabled={!!run} onClick={() => setMode(m)}>
                    {m === "create" ? "\uf067 " + t.trCreate : m === "append" ? "\uf0fe " + t.trAppend : "\uf021 " + t.trReplace}
                  </button>
                ))}
              </div>
            </F>
            <F label={t.trTable}>
              {mode === "create" ? (
                <input className="grow" value={name} disabled={!!run} spellCheck={false} onChange={(e) => setName(e.target.value)} />
              ) : (
                <Select className="grow" value={name} disabled={!!run} onChange={(e) => setName(e.target.value)}>
                  {!tables.length && <option value="">-</option>}
                  {tables.map((n) => <option key={n} value={n}>{n}</option>)}
                </Select>
              )}
              {isDb2 && mode === "create" && (
                <input className="obj-sys" value={sysName} maxLength={10} disabled={!!run} spellCheck={false}
                  placeholder={t.objSystemName} title={t.objSystemName} onChange={(e) => setSysName(e.target.value.toUpperCase())} />
              )}
            </F>

            <div className="f-section">{t.trSource}</div>
            <F label="WHERE">
              <input className="grow" value={filter} disabled={!!run} spellCheck={false} placeholder={t.trFilterPh}
                onChange={(e) => setFilter(e.target.value)} />
              <span className="tr-total">
                {loading ? <Spinner size={13} /> : total != null ? `${total.toLocaleString()} ${pl(total, t.rows, t.rows1)}` : ""}
              </span>
            </F>
          </div>
        )}

        {filterErr && filter.trim() && <pre className="obj-script err">{filterErr}</pre>}
        {kind === "db" && writeHeld && !filterErr && filterOk === filter.trim() && (
          <p className="obj-warn tr-warn">
            {"\uf071"} {t.trFilterWrites}{" "}
            {policyOf(src) === "block" ? `${t.policyBlocked} (${profileOf(src)?.name ?? ""})` : <button type="button" disabled={!!run} onClick={() => void allowWrite(filterOk)}>{t.trFilterRunAnyway}</button>}
          </p>
        )}
        {kind === "db" && sameTable && <p className="obj-warn">{t.trSameTable}</p>}
        {kind === "db" && planErr && <pre className="obj-script err">{planErr}</pre>}
        {kind === "db" && plan && (journal === "no" || journal === "unknown") && (
          <div className={"tr-journal" + (journal === "no" ? " bad" : "")}>
            <p>{"\uf071"} {journal === "no" ? (mode === "create" ? t.trNoJournalLib : t.trNoJournal) : t.trJournalUnknown}</p>
            <label className="check">
              <input type="checkbox" checked={noTx} disabled={!!run} onChange={(e) => setNoTx(e.target.checked)} />
              {t.trNoTx}
            </label>
          </div>
        )}
        {kind === "db" && plan && (journal === "yes" || journal === "na") && <p className="tr-tx-ok">{"\uf00c"} {t.trJournalOk}</p>}
        {kind === "db" && plan?.warnings.map((w) => <p key={w} className="obj-warn tr-warn">{"\uf071"} {w}</p>)}

        {cols.length > 0 && (
          <>
            <div className="obj-cols-head">{t.trColumns} ({cols.filter((c) => !c.skip).length}/{cols.length})</div>
            <div className="tr-cols">
              <div className="tr-row tr-head">
                <span />
                <span>{t.trSrcCol}</span>
                <span />
                <span>{t.trDstCol}</span>
                <span>{t.trDstType}</span>
              </div>
              {cols.map((c, i) => (
                <div key={c.src_name} className={"tr-row" + (c.skip ? " off" : "")}>
                  <input type="checkbox" checked={!c.skip} disabled={!!run || (mode !== "create" && !c.dst_name)}
                    onChange={(e) => setCol(i, { skip: !e.target.checked })} />
                  <span className="tr-src" title={c.src_type}>
                    {c.pk && <span className="tr-pk">{"\uf084"}</span>}
                    <b>{c.src_name}</b> <span className="muted">{c.src_type.toLowerCase()}</span>
                  </span>
                  <span className="tr-arrow">{"\uf061"}</span>
                  {mode === "create" ? (
                    <input value={c.dst_name} disabled={!!run || c.skip} spellCheck={false} onChange={(e) => setCol(i, { dst_name: e.target.value })} />
                  ) : (
                    <span className={c.dst_name ? "" : "muted"}>{c.dst_name || t.trNoMatch}</span>
                  )}
                  {mode === "create" ? (
                    <input value={c.dst_type} disabled={!!run || c.skip} spellCheck={false} onChange={(e) => setCol(i, { dst_type: e.target.value })} />
                  ) : <span />}
                </div>
              ))}
            </div>
          </>
        )}

        {cols.length > 0 && (
          <>
            <button type="button" className="tr-script-toggle" onClick={() => setShowScript((x) => !x)}>
              {showScript ? "\uf0d7" : "\uf0da"} {t.trScript}
            </button>
            {showScript && <pre className={"obj-script" + (scriptErr ? " err" : "")}>{scriptErr ?? (script ?? []).join(";\n\n") + ";"}</pre>}
          </>
        )}

        {run && kind === "file" && (
          <div className="tr-progress"><span><Spinner size={13} /> {t.gridExporting}</span><span className="muted">{fmtMs(Math.round(performance.now() - run.t0))}</span></div>
        )}
        {kind === "file" && fileMsg && <p className="tr-done">{"\uf00c"} {fileMsg}</p>}
        {run && kind === "db" && (
          <div className="tr-progress">
            <div className="tr-bar"><div className="tr-fill" style={{ width: `${pct ?? 100}%` }} data-indet={pct == null ? "1" : undefined} /></div>
            <span><Spinner size={13} /> {run.done.toLocaleString()}{total != null ? ` / ${total.toLocaleString()}` : ""} {t.rows}</span>
            <span className="muted">{fmtMs(Math.round(performance.now() - run.t0))}</span>
          </div>
        )}
        {kind === "db" && report && (
          <p className="tr-done">
            {"\uf00c"} {report.rows.toLocaleString()} {pl(report.rows, t.trCopied, t.trCopied1)} {fmtMs(report.elapsed_ms)}
            {report.created ? ` - ${t.trCreated}` : ""}
            {!report.transactional ? ` - ${t.trWasNoTx}` : ""}
          </p>
        )}
        {runErr?.k === kind && <pre className="obj-script err">{runErr.m}</pre>}

        <div className="buttons">
          {run && kind === "db" ? (
            <button className="danger" onClick={cancel}>{"\uf04d"} {t.trStop}</button>
          ) : kind === "file" ? (
            <>
              <button disabled={!!run} onClick={onClose}>{fileMsg ? t.close : t.cancel}</button>
              <button className="primary" disabled={!!run || (!!filterErr && !!filter.trim())} onClick={exportFile}>{"\uf019"} {t.gridExport}</button>
            </>
          ) : (
            <>
              <button onClick={onClose}>{report ? t.close : t.cancel}</button>
              {!report && (
                <button className="primary" disabled={!canRun} onClick={start}>{"\uf0c5"} {t.trRun}</button>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
