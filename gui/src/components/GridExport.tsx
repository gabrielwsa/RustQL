import { useState } from "react";
import Select from "./Select";
import { save } from "@tauri-apps/plugin-dialog";
import type { DriverKind, QueryResult, Value } from "../api";
import { exportResult, ExportFormat } from "../grid/view";
import { t, pl } from "../i18n";

const FORMATS: { f: ExportFormat; label: string; ext: string }[] = [
  { f: "csv", label: "CSV", ext: "csv" },
  { f: "json", label: "JSON", ext: "json" },
  { f: "sql", label: "SQL INSERT", ext: "sql" },
  { f: "markdown", label: "Markdown", ext: "md" },
  { f: "xlsx", label: "XLSX (Excel)", ext: "xlsx" },
];

interface Props {
  columns: QueryResult["columns"];
  rows: Value[][];
  table: string;
  dialect: DriverKind | null;
  /** consulta que pode ser reexecutada para buscar tudo; null desabilita a opção */
  rerun: { id: string; sql: string } | null;
  onClose(): void;
  onDone(msg: string): void;
}

// escolhe o formato, pede o arquivo e grava pelo backend
export default function GridExport(p: Props) {
  const [fmt, setFmt] = useState<ExportFormat>("csv");
  const [all, setAll] = useState(false);
  const [table, setTable] = useState(p.table);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const go = async () => {
    const info = FORMATS.find((x) => x.f === fmt)!;
    const path = await save({
      defaultPath: `${(table || "resultado").replace(/[^\w.-]+/g, "_")}.${info.ext}`,
      filters: [{ name: info.label, extensions: [info.ext] }],
    });
    if (!path) return;
    setBusy(true);
    setErr("");
    try {
      const r = await exportResult({
        path, format: fmt, table: table.trim() || null, dialect: p.dialect,
        columns: p.columns, rows: all && p.rerun ? [] : p.rows, rerun: all ? p.rerun : null,
      });
      p.onDone(`${r.rows} ${pl(r.rows, t.gridExported, t.gridExported1)} ${path}`);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="overlay" onMouseDown={() => !busy && p.onClose()}>
      <div className="dialog narrow" onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => { if (e.key === "Escape" && !busy) p.onClose(); }}>
        <h3>{t.gridExportTitle}</h3>
        <label>{t.gridFormat}
          <Select value={fmt} onChange={(e) => setFmt(e.target.value as ExportFormat)} autoFocus>
            {FORMATS.map((x) => <option key={x.f} value={x.f}>{x.label}</option>)}
          </Select>
        </label>
        {fmt === "sql" && (
          <label>{t.gridTable}
            <input value={table} onChange={(e) => setTable(e.target.value)} spellCheck={false} />
          </label>
        )}
        <div className="muted small">{p.rows.length} {pl(p.rows.length, t.gridLoadedRows, t.gridLoadedRows1)}</div>
        <label className="check">
          <input type="checkbox" checked={all} disabled={!p.rerun} onChange={(e) => setAll(e.target.checked)} />
          {t.gridAllRows}
        </label>
        {err && <div className="msg err">{err}</div>}
        <div className="buttons">
          <button disabled={busy} onClick={p.onClose}>{t.cancel}</button>
          <button className="primary" disabled={busy} onClick={go}>{busy ? t.gridExporting : t.gridExport}</button>
        </div>
      </div>
    </div>
  );
}
