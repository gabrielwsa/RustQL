// edição inline do grid: descobre se o resultado é editável e fala com o edit.rs
import { invoke } from "@tauri-apps/api/core";
import { api, ConnectionConfig, DriverKind, Value } from "../api";
import { Entity, EntityColumn, entityApi } from "../entity/api";
import { t } from "../i18n";

export interface EditTable { schema: string | null; name: string }
/** espelha edit.rs: expressões permitidas (lista fechada, nunca SQL livre) */
export type SqlExpr = "current_timestamp" | "current_date" | "current_time";
/** valor novo de célula: literal, DEFAULT da coluna ou expressão */
export type CellValue = Value | { t: "default" } | { t: "expr"; v: SqlExpr };
export type RowChange =
  | { op: "update"; key: [string, Value][]; set: [string, CellValue][] }
  | { op: "insert"; values: [string, CellValue][] }
  | { op: "delete"; key: [string, Value][] };
export interface EditStatement { sql: string; expect_one: boolean }

export const editApi = {
  script: (req: { dialect: DriverKind; table: EditTable; system_naming: boolean; changes: RowChange[] }) =>
    invoke<EditStatement[]>("edit_script", { req }),
  lookup: (connId: string, sql: string) => invoke<Value[]>("edit_lookup", { connId, sql }),
  apply: (connId: string, statements: EditStatement[], noTx = false) =>
    invoke<{ applied: number; transactional: boolean; in_user_tx?: boolean }>("apply_changes", { connId, statements, noTx }),
};

export const scriptText = (s: EditStatement[]) => s.map((x) => x.sql + ";\n").join("");

/** o que a grade precisa para editar */
export interface EditMeta {
  conn: ConnectionConfig;
  table: EditTable;
  /** chave escolhida pelo usuário (ID virtual), não PK/UNIQUE da tabela */
  virtual?: boolean;
  /** com ID virtual: dados para trocar as colunas */
  needKey?: NeedKey;
  systemNaming: boolean;
  /** nome da coluna da tabela para cada coluna do resultado; null = não editável */
  colNames: (string | null)[];
  /** colunas do resultado que formam a chave */
  keyIdx: number[];
  /** coluna da entidade (nulável, padrão, tipo completo) por coluna do resultado */
  cols: (EntityColumn | null)[];
  fks: ResultFk[];
}

/** chave estrangeira em termos do resultado: colunas do resultado -> tabela/colunas referenciadas */
export interface ResultFk { name: string; cols: number[]; refPath: string[]; refTable: string; refCols: string[] }

/** FKs da entidade cujas colunas estão todas no resultado */
function resultFks(conn: ConnectionConfig, e: Entity, columns: string[]): ResultFk[] {
  const idx = (n: string) => {
    const i = columns.indexOf(n);
    return i >= 0 ? i : columns.findIndex((c) => c.toLowerCase() === n.toLowerCase());
  };
  return e.foreign_keys.flatMap((fk) => {
    const cols = fk.columns.map(idx);
    if (cols.some((i) => i < 0)) return [];
    const schema = fk.ref_schema ?? e.schema;
    const refPath = conn.driver === "sqlite" || !schema ? ["tables", fk.ref_table] : [schema, "tables", fk.ref_table];
    return [{ name: fk.name, cols, refPath, refTable: fk.ref_table, refCols: fk.ref_columns }];
  });
}

const EDITABLE: DriverKind[] = ["postgres", "mysql", "mariadb", "sqlite", "db2i"];
const IDENT = String.raw`(?:"(?:[^"]|"")+"|\x60[^\x60]+\x60|[\w#@$]+)`;

function stripComments(sql: string): string {
  return sql.replace(/--[^\n]*/g, " ").replace(/\/\*[\s\S]*?\*\//g, " ");
}

/** lista do SELECT só com colunas simples ou *: sem expressão, alias, DISTINCT, GROUP BY */
export function plainSelectList(sql: string): boolean {
  const s = stripComments(sql).replace(/'(?:[^']|'')*'/g, "''");
  if (/\b(distinct|group\s+by|having)\b/i.test(s)) return false;
  const m = s.match(/^\s*select\s+([\s\S]*?)\s+from\b/i);
  if (!m) return false;
  const item = new RegExp(String.raw`^(?:${IDENT}\s*\.\s*){0,2}(?:${IDENT}|\*)$`);
  return m[1].split(",").every((x) => item.test(x.trim()) && !/^(as|top)$/i.test(x.trim()));
}

/** partes do nome da tabela, sem aspas; sem aspas o nome é dobrado como o banco faz */
export function tableParts(d: DriverKind, text: string): string[] {
  return (text.match(new RegExp(IDENT, "g")) ?? []).map((p) => {
    if (p.startsWith('"')) return p.slice(1, -1).replace(/""/g, '"');
    if (p.startsWith("`")) return p.slice(1, -1);
    return d === "postgres" ? p.toLowerCase() : d === "db2i" ? p.toUpperCase() : p;
  });
}

const lit = (s: string) => `'${s.replace(/'/g, "''")}'`;

async function scalar(connId: string, sql: string): Promise<string | null> {
  const v = (await editApi.lookup(connId, sql))[0];
  return v && v.t !== "null" && "v" in v ? String(v.v).trim() : null;
}

/** caminho do navegador [schema, "tables", nome] (SQLite: ["tables", nome]) */
export async function tablePath(conn: ConnectionConfig, text: string): Promise<string[] | null> {
  const d = conn.driver;
  const parts = tableParts(d, text);
  if (parts.length === 0 || parts.length > 2) return null;
  const name = parts[parts.length - 1];
  if (d === "sqlite") return parts.length === 1 || parts[0].toLowerCase() === "main" ? ["tables", name] : null;
  if (d === "postgres") {
    // resolve pelo search_path, igual à consulta
    const row = await editApi.lookup(conn.id,
      `SELECT n.nspname, c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.oid = to_regclass(${lit(text)})`);
    return row.length === 2 && row[0].t === "text" && row[1].t === "text" ? [row[0].v, "tables", row[1].v] : null;
  }
  let schema = parts.length === 2 ? parts[0] : null;
  if (!schema && (d === "mysql" || d === "mariadb")) schema = await scalar(conn.id, "SELECT DATABASE()");
  if (!schema && d === "db2i") {
    schema = conn.properties.naming === "system"
      // naming system: primeira biblioteca da lista que tem o arquivo
      ? await scalar(conn.id, `SELECT L.SCHEMA_NAME FROM QSYS2.LIBRARY_LIST_INFO L JOIN QSYS2.SYSTABLES T ON T.TABLE_SCHEMA = L.SCHEMA_NAME AND T.TABLE_NAME = ${lit(name)} ORDER BY L.ORDINAL_POSITION FETCH FIRST 1 ROW ONLY`)
      : await scalar(conn.id, "VALUES CURRENT SCHEMA");
  }
  return schema ? [schema, "tables", name] : null;
}

/** chave: PK, senão UNIQUE com todas as colunas NOT NULL */
export function entityKey(e: Entity): string[] | null {
  const pk = e.columns.filter((c) => c.pk).map((c) => c.name);
  if (pk.length) return pk;
  const notNull = (cols: string[]) => cols.length > 0 && cols.every((n) => e.columns.some((c) => c.name === n && !c.nullable));
  const u = e.constraints.find((c) => (c.kind === "pk" || c.kind === "unique") && notNull(c.columns))
    ?? e.indexes.find((i) => i.unique && notNull(i.columns));
  return u ? u.columns : null;
}

// ID virtual: colunas escolhidas pelo usuário como chave de tabela sem PK/UNIQUE.
// Guardado por conexão + tabela (localStorage), como no DBeaver.
const VK = "virtualKeys";
const vkId = (connId: string, schema: string | null, name: string) => `${connId}|${schema ?? ""}|${name}`;
function vkAll(): Record<string, string[]> {
  try { return JSON.parse(localStorage.getItem(VK) ?? "{}"); } catch { return {}; }
}
export function virtualKey(connId: string, schema: string | null, name: string): string[] | null {
  const k = vkAll()[vkId(connId, schema, name)];
  return Array.isArray(k) && k.length ? k : null;
}
export function setVirtualKey(connId: string, schema: string | null, name: string, cols: string[] | null) {
  const all = vkAll();
  const id = vkId(connId, schema, name);
  if (cols && cols.length) all[id] = cols; else delete all[id];
  localStorage.setItem(VK, JSON.stringify(all));
}

/** tabela sem chave: dá para escolher um ID virtual */
export interface NeedKey { connId: string; schema: string | null; name: string; columns: { name: string; type: string; nullable: boolean; inResult: boolean }[] }

/** EditMeta ou o motivo (texto curto) de ser somente leitura */
export async function loadEditMeta(connId: string, sql: string, tableText: string, columns: string[]): Promise<EditMeta | { ro: string; fks?: ResultFk[]; needKey?: NeedKey }> {
  const conn = (await api.listConnections()).find((c) => c.id === connId);
  if (!conn) return { ro: t.geRoTable };
  if (conn.read_only) return { ro: t.geRoConn };
  if (!EDITABLE.includes(conn.driver)) return { ro: t.geRoDriver };
  if (!plainSelectList(sql)) return { ro: t.geRoCols };
  let e: Entity;
  try {
    const path = await tablePath(conn, tableText);
    if (!path) return { ro: t.geRoTable };
    e = await entityApi.get(connId, path);
    if (e.kind !== "table") return { ro: t.geRoTable };
  } catch {
    return { ro: t.geRoTable };
  }
  const fks = resultFks(conn, e, columns);
  const schema0 = conn.driver === "sqlite" ? null : e.schema;
  const real = entityKey(e);
  const vk = real ? null : virtualKey(connId, schema0, e.name);
  // ID virtual com coluna que não existe mais: ignora
  const key = real ?? (vk && vk.every((k) => e.columns.some((c) => c.name === k)) ? vk : null);
  const lower = columns.map((c) => c.toLowerCase());
  const needKey: NeedKey = {
    connId, schema: schema0, name: e.name,
    columns: e.columns.map((c) => ({ name: c.name, type: c.data_type, nullable: c.nullable, inResult: lower.includes(c.name.toLowerCase()) })),
  };
  if (!key) return { ro: t.geRoNoKey, fks, needKey };
  const colNames = columns.map((n) => {
    const exact = e.columns.find((c) => c.name === n);
    if (exact) return exact.name;
    const ci = e.columns.filter((c) => c.name.toLowerCase() === n.toLowerCase());
    return ci.length === 1 ? ci[0].name : null;
  });
  // coluna repetida no resultado: só a primeira é editável
  colNames.forEach((n, i) => { if (n && colNames.indexOf(n) !== i) colNames[i] = null; });
  const keyIdx = key.map((k) => colNames.indexOf(k));
  if (keyIdx.some((i) => i < 0)) return { ro: real ? t.geRoKeyCols : t.geRoVkCols, fks, needKey: real ? undefined : needKey };
  const schema = conn.driver === "sqlite" ? null : e.schema;
  const cols = colNames.map((n) => (n ? e.columns.find((c) => c.name === n) ?? null : null));
  return { conn, table: { schema, name: e.name }, virtual: !real, needKey: real ? undefined : needKey, systemNaming: conn.driver === "db2i" && conn.properties.naming === "system", colNames, keyIdx, cols, fks };
}

const INT_T = /int|serial|^bit$/i;
const NUM_T = /float|double|real|numeric|decimal|number|money|^dec/i;
const NUM_RE = /^[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$/;

/** marca de LOB cortado pelo driver (Db2 for i, acima de 4 MB): valor incompleto, não editável */
export const TRUNC_RE = / \[\.\.\. \d+ no total\]$/;

/** texto digitado -> valor, pelo tipo da coluna e pelo valor original */
export function parseInput(text: string, typeName: string, orig: Value | null): Value {
  const s = text.trim();
  if (orig?.t === "bool" || /^bool/i.test(typeName)) {
    const l = s.toLowerCase();
    if (["true", "t", "1"].includes(l)) return { t: "bool", v: true };
    if (["false", "f", "0"].includes(l)) return { t: "bool", v: false };
  }
  if ((orig?.t === "int" || INT_T.test(typeName)) && /^[-+]?\d+$/.test(s)) {
    const n = Number(s);
    if (Number.isSafeInteger(n)) return { t: "int", v: n };
  }
  if ((orig?.t === "float" || orig?.t === "int" || NUM_T.test(typeName)) && NUM_RE.test(s)) {
    const n = Number(s);
    // só vira número se não perder precisão; senão vai como texto
    if (Number.isFinite(n) && String(n) === s.replace(/^\+/, "")) return Number.isInteger(n) && Number.isSafeInteger(n) ? { t: "int", v: n } : { t: "float", v: n };
  }
  return { t: "text", v: text };
}

/** mesmo valor e mesmo tipo (DEFAULT/expressão nunca é igual ao original) */
export const sameTyped = (a: Value, b: CellValue) => a.t === b.t && (a.t === "null" || ("v" in a && "v" in b && a.v === b.v));

export const isSpecial = (v: CellValue): v is { t: "default" } | { t: "expr"; v: SqlExpr } => v.t === "default" || v.t === "expr";

/** SQL da expressão no dialeto (igual ao edit.rs, só para exibir) */
export function exprSql(d: DriverKind | null | undefined, e: SqlExpr): string {
  const db2 = d === "db2i" || d === "db2";
  if (e === "current_timestamp") return db2 ? "CURRENT TIMESTAMP" : d === "mssql" ? "SYSDATETIME()" : "CURRENT_TIMESTAMP";
  if (e === "current_date") return db2 ? "CURRENT DATE" : d === "mssql" ? "CAST(GETDATE() AS DATE)" : "CURRENT_DATE";
  return db2 ? "CURRENT TIME" : d === "mssql" ? "CAST(GETDATE() AS TIME)" : "CURRENT_TIME";
}

/** valor para exibir/copiar: DEFAULT e expressões viram o texto SQL */
export function shown(v: CellValue, d?: DriverKind | null): Value {
  if (v.t === "default") return { t: "text", v: "DEFAULT" };
  if (v.t === "expr") return { t: "text", v: exprSql(d, v.v) };
  return v;
}

/** expressão de data/hora pelo tipo da coluna; null = não é temporal */
export function temporalExpr(typeName: string): SqlExpr | null {
  const s = typeName.toLowerCase();
  if (/timestamp|datetime|smalldatetime/.test(s)) return "current_timestamp";
  if (/^date\b|^date$/.test(s)) return "current_date";
  if (/^time\b|^time$|^timetz/.test(s)) return "current_time";
  return null;
}

/** coluna que guarda UUID: uuid, uniqueidentifier ou char(36) */
export const isUuidType = (typeName: string, fullType?: string | null) =>
  /uuid|uniqueidentifier/i.test(typeName) || /char\w*\s*\(\s*36\s*\)/i.test(fullType ?? "") || /char\w*\s*\(\s*36\s*\)/i.test(typeName);

/** UUID v4 (crypto.randomUUID quando houver) */
export function newUuid(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const b = crypto.getRandomValues(new Uint8Array(16));
  b[6] = (b[6] & 0x0f) | 0x40;
  b[8] = (b[8] & 0x3f) | 0x80;
  const h = [...b].map((x) => x.toString(16).padStart(2, "0")).join("");
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
}
