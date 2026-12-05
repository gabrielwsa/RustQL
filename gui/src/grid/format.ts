// formatos de cópia do grid (mesmas regras do export.rs, que tem os testes)
import type { DriverKind, Value } from "../api";

export type CopyFormat = "tsv" | "csv" | "sql" | "json" | "markdown";

export function b64ToBytes(b64: string): Uint8Array {
  try {
    const s = atob(b64);
    const out = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
    return out;
  } catch {
    return new Uint8Array(0);
  }
}

export function b64ToHex(b64: string): string {
  let h = "";
  for (const b of b64ToBytes(b64)) h += b.toString(16).padStart(2, "0");
  return h;
}

/** texto puro da célula; NULL vira null */
export function plain(v: Value): string | null {
  switch (v.t) {
    case "null": return null;
    case "bytes": return b64ToHex(v.v);
    default: return String(v.v);
  }
}

/** texto usado no filtro rápido e na ordenação de texto */
export function searchText(v: Value): string {
  return v.t === "null" ? "" : v.t === "bytes" ? "" : String(v.v);
}

/** texto exibido na célula; binário como hex (só o começo) */
export function cellText(v: Value): string {
  switch (v.t) {
    case "null": return "[NULL]";
    case "bytes": {
      // decodifica só o começo: blobs grandes não pesam na rolagem
      const len = (v.v.length * 3) / 4 - (v.v.endsWith("==") ? 2 : v.v.endsWith("=") ? 1 : 0);
      let h = "";
      for (const x of b64ToBytes(v.v.slice(0, 44)).subarray(0, 32)) h += x.toString(16).padStart(2, "0");
      return `0x${h.toUpperCase()}${len > 32 ? `... (${len} bytes)` : ""}`;
    }
    default: return String(v.v);
  }
}

function csvField(s: string, sep: string): string {
  return s.includes(sep) || /["\n\r]/.test(s) || s.startsWith(" ") || s.endsWith(" ")
    ? `"${s.replace(/"/g, '""')}"` : s;
}

function csv(names: string[], rows: Value[][], sep: string, header: boolean): string {
  const lines = header ? [names.map((n) => csvField(n, sep)).join(sep)] : [];
  for (const r of rows) lines.push(r.map((v) => { const s = plain(v); return s == null ? "" : csvField(s, sep); }).join(sep));
  return lines.join("\n") + "\n";
}

// cópia comum (Ctrl+C): dado bruto, sem aspas, sem os espaços de preenchimento
// (CHAR do Db2) e sem quebra de linha no fim, para colar direto num campo
function tsv(names: string[], rows: Value[][], header: boolean): string {
  const lines = header ? [names.join("\t")] : [];
  for (const r of rows) lines.push(r.map((v) => (plain(v) ?? "").trim()).join("\t"));
  return lines.join("\n");
}

export function quoteIdent(d: DriverKind, name: string): string {
  if (d === "mysql" || d === "mariadb" || d === "clickhouse") return "`" + name.replace(/`/g, "``") + "`";
  if (d === "mssql") return "[" + name.replace(/]/g, "]]") + "]";
  return '"' + name.replace(/"/g, '""') + '"';
}

export function sqlLiteral(d: DriverKind, v: Value): string {
  switch (v.t) {
    case "null": return "NULL";
    case "bool":
      return ["db2i", "db2", "mssql", "oracle"].includes(d) ? (v.v ? "1" : "0") : v.v ? "TRUE" : "FALSE";
    case "int": return String(v.v);
    case "float": return Number.isFinite(v.v) ? String(v.v) : `'${v.v}'`;
    case "text": {
      let e = v.v.replace(/'/g, "''");
      if (d === "mysql" || d === "mariadb") e = e.replace(/\\/g, "\\\\");
      return `'${e}'`;
    }
    case "bytes": {
      const h = b64ToHex(v.v);
      if (d === "postgres") return `'\\x${h}'::bytea`;
      if (d === "db2i" || d === "db2") return `BX'${h.toUpperCase()}'`;
      if (d === "mssql") return `0x${h}`;
      return `X'${h}'`;
    }
  }
}

function uniqueNames(names: string[]): string[] {
  const seen: string[] = [];
  for (const n of names) {
    let k = n, i = 2;
    while (seen.includes(k)) k = `${n}_${i++}`;
    seen.push(k);
  }
  return seen;
}

function jsonValue(v: Value): unknown {
  switch (v.t) {
    case "null": return null;
    case "bytes": return b64ToHex(v.v);
    case "float": return Number.isFinite(v.v) ? v.v : String(v.v);
    default: return v.v;
  }
}

function markdown(names: string[], rows: Value[][]): string {
  const cell = (s: string) => s.replace(/\\/g, "\\\\").replace(/\|/g, "\\|").replace(/\r\n|\n|\r/g, "<br>");
  const out = ["| " + names.map(cell).join(" | ") + " |"];
  out.push("|" + names.map((_, j) =>
    rows.length > 0 && rows.every((r) => ["int", "float", "null"].includes(r[j]?.t)) ? " ---: |" : " --- |").join(""));
  for (const r of rows) out.push("| " + r.map((v) => { const s = plain(v); return s == null ? "NULL" : cell(s); }).join(" | ") + " |");
  return out.join("\n") + "\n";
}

/** texto da seleção no formato pedido; `header` só vale para TSV (Ctrl+C não leva cabeçalho) */
export function formatRows(
  fmt: CopyFormat, names: string[], rows: Value[][],
  opts: { dialect?: DriverKind | null; table?: string; header?: boolean } = {},
): string {
  switch (fmt) {
    case "tsv": return tsv(names, rows, opts.header ?? false);
    case "csv": return csv(names, rows, ",", true);
    case "json": {
      const keys = uniqueNames(names);
      return JSON.stringify(rows.map((r) => Object.fromEntries(r.map((v, j) => [keys[j], jsonValue(v)]))), null, 2) + "\n";
    }
    case "markdown": return markdown(names, rows);
    case "sql": {
      const d = opts.dialect ?? "postgres";
      const head = `INSERT INTO ${opts.table || "tabela"} (${names.map((n) => quoteIdent(d, n)).join(", ")}) VALUES (`;
      return rows.map((r) => head + r.map((v) => sqlLiteral(d, v)).join(", ") + ");\n").join("");
    }
  }
}

function stripComments(sql: string): string {
  return sql.replace(/--[^\n]*/g, " ").replace(/\/\*[\s\S]*?\*\//g, " ");
}

/** instrução que só lê e pode virar subconsulta (SELECT / WITH / VALUES) */
export function isQuerySql(sql: string): boolean {
  const s = stripComments(sql).trim().toLowerCase();
  if (/^(select|values)\b/.test(s)) return true;
  return /^with\b/.test(s) && !/\b(insert|update|delete|merge)\b/.test(s);
}

/** SELECT COUNT(*) sobre a instrução original; quebra de linha protege comentário no fim */
export function countSql(sql: string): string {
  let inner = sql.trim().replace(/;+\s*$/, "").trimEnd();
  // ORDER BY final não muda a contagem e o SQL Server o recusa em subconsulta (aba de dados
  // ordena pela PK); com TOP/LIMIT/OFFSET/FETCH ele limita as linhas, então fica
  if (!/\b(top|limit|offset|fetch)\b/i.test(inner)) inner = inner.replace(/\s+order\s+by\s+[^()';]*$/i, "");
  return `SELECT COUNT(*) FROM (\n${inner}\n) t`;
}

/** tabela de um SELECT simples (um FROM, sem JOIN/UNION/subconsulta); senão null */
export function sourceTable(sql: string): string | null {
  const s = stripComments(sql).replace(/'(?:[^']|'')*'/g, "''").trim().replace(/;+\s*$/, "");
  if (!/^select\b/i.test(s)) return null;
  if (/\b(join|union|intersect|except)\b/i.test(s)) return null;
  const froms = s.match(/\bfrom\b/gi);
  if (!froms || froms.length !== 1) return null;
  const ident = String.raw`(?:"(?:[^"]|"")+"|\x60[^\x60]+\x60|\[[^\]]+\]|[\w#@$]+)`;
  const m = s.match(new RegExp(String.raw`\bfrom\s+(${ident}(?:\s*[./]\s*${ident}){0,2})(\s*,)?`, "i"));
  if (!m || m[2]) return null;
  // junta as partes sem os espaços em volta de . e /
  return (m[1].match(new RegExp(`${ident}|[./]`, "g")) ?? []).join("");
}
