import { invoke } from "@tauri-apps/api/core";

// espelha core/src/model.rs
export type DriverKind =
  | "postgres" | "mysql" | "mariadb" | "sqlite" | "mssql"
  | "oracle" | "db2" | "db2i" | "clickhouse" | "duckdb";
/** perfil de conexão (core/src/profile.rs) */
export type EditPolicy = "confirm" | "block" | "allow";
export interface Profile { id: string; name: string; color: string; policy: EditPolicy }

export type SshAuth = "password" | "key" | "agent";
export interface SshTunnel { host: string; port: number; user: string; auth: SshAuth; key_path: string | null }

export interface ConnectionConfig {
  id: string;
  name: string;
  driver: DriverKind;
  host: string;
  port: number | null;
  database: string;
  user: string;
  folder: string | null;
  /** perfil (cor + política); null = neutro */
  profile_id: string | null;
  read_only: boolean;
  ssh: SshTunnel | null;
  save_password: boolean;
  properties: Record<string, string>;
}

export interface DriverInfo {
  kind: DriverKind;
  label: string;
  default_port: number | null;
  file_based: boolean;
  available: boolean;
}

export type ObjectKind =
  | "database" | "schema" | "folder" | "table" | "view" | "column" | "index"
  | "constraint" | "foreignkey" | "trigger" | "function" | "procedure" | "sequence" | "user";

export interface DbObject { name: string; kind: ObjectKind; has_children: boolean; detail: string | null }

export type Value =
  | { t: "null" }
  | { t: "bool"; v: boolean }
  | { t: "int"; v: number }
  | { t: "float"; v: number | "NaN" | "Infinity" | "-Infinity" }
  | { t: "text"; v: string }
  | { t: "bytes"; v: string };

export interface QueryResult {
  columns: { name: string; type_name: string }[];
  rows: Value[][];
  affected: number | null;
  has_more: boolean;
  elapsed_ms: number;
  /** avisos do servidor (PRINT, RAISE NOTICE) e "só o 1º conjunto de resultados aparece" */
  notices?: string[];
  /** cursor aberto no servidor: "buscar mais" continua dele (api.fetchMore) */
  cursor?: number;
}

export interface Statement { text: string; start: number; end: number }

/** texto do erro que o backend usa para pedir a senha */
export const PASSWORD_REQUIRED = "PASSWORD_REQUIRED";
/** `UNREACHABLE|host:porta|detalhe` (Error::Unreachable) */
export const UNREACHABLE = "UNREACHABLE|";
/** `CONFIRM_WRITE|perfil`: o WHERE/ORDER BY altera dados e a tela ainda não confirmou (N2) */
export const CONFIRM_WRITE = "CONFIRM_WRITE|";
export const isConfirmWrite = (e: unknown) => String(e).startsWith(CONFIRM_WRITE);

// consultas em andamento por conexão (P9): a sessão é uma só, a próxima espera a atual
const inflight = new Map<string, Set<number>>();
const inflightSubs = new Set<() => void>();
let inflightSeq = 0;
function tracked<T>(id: string, call: () => Promise<T>): Promise<T> {
  const k = ++inflightSeq;
  let s = inflight.get(id);
  if (!s) inflight.set(id, (s = new Set()));
  const set = s;
  set.add(k);
  inflightSubs.forEach((f) => f());
  return call().finally(() => { set.delete(k); inflightSubs.forEach((f) => f()); });
}
/** marca do momento: guardar antes de pedir a própria consulta */
export const inflightMark = () => inflightSeq;
/** alguma consulta da conexão pedida até `mark` ainda está rodando? */
export const busyBefore = (id: string, mark: number) => [...(inflight.get(id) ?? [])].some((k) => k <= mark);
export function onInflight(f: () => void): () => void {
  inflightSubs.add(f);
  return () => { inflightSubs.delete(f); };
}

export const api = {
  listDrivers: () => invoke<DriverInfo[]>("list_drivers"),
  listConnections: () => invoke<ConnectionConfig[]>("list_connections"),
  parseUrl: (url: string) => invoke<{ cfg: ConnectionConfig; password: string | null }>("parse_url", { url }),
  saveConnection: (cfg: ConnectionConfig, password?: string, sshPassword?: string) =>
    invoke<void>("save_connection", { cfg, password, sshPassword }),
  importDbeaver: () => invoke<{ added: string[]; skipped: [string, string][] }>("import_dbeaver"),
  profilesInit: (legacy: { test_color: string; prod_color: string; prod_policy: EditPolicy } | null) =>
    invoke<Profile[]>("profiles_init", { legacy }),
  saveProfile: (profile: Profile) => invoke<Profile[]>("save_profile", { profile }),
  deleteProfile: (id: string) => invoke<Profile[]>("delete_profile", { id }),
  deleteConnection: (id: string) => invoke<void>("delete_connection", { id }),
  testConnection: (cfg: ConnectionConfig, password?: string, sshPassword?: string, trustHost?: string) =>
    invoke<{ version: string }>("test_connection", { cfg, password, sshPassword, trustHost }),
  connect: (id: string, password?: string, remember?: boolean, sshPassword?: string, trustHost?: string) =>
    invoke<{ version: string }>("connect", { id, password, remember, sshPassword, trustHost }),
  disconnect: (id: string) => invoke<void>("disconnect", { id }),
  children: (id: string, path: string[]) => invoke<DbObject[]>("children", { id, path }),
  ddl: (id: string, path: string[]) => invoke<string>("ddl", { id, path }),
  /** `fragments`: WHERE/ORDER BY da aba de dados, conferidos no backend (um pedaço só cada) */
  execute: (id: string, sql: string, fetchSize: number | null, fragments?: string[], confirmed?: boolean) =>
    tracked(id, () => invoke<QueryResult>("execute", { id, sql, fetchSize, fragments: fragments ?? null, confirmed: confirmed ?? null })),
  // (BT4) total de linhas da consulta: COUNT(*) por fora ou, se o banco recusar, lendo o resultado
  countRows: (id: string, sql: string) => tracked(id, () => invoke<number>("count_rows", { id, sql })),
  /** próximas `n` linhas do cursor; null = cursor fechado (refazer a consulta com limite maior) */
  fetchMore: (id: string, cursor: number, n: number) => tracked(id, () => invoke<QueryResult | null>("fetch_more", { id, cursor, n })),
  cancel: (id: string) => invoke<void>("cancel", { id }),
  /** transação aberta pelo usuário? `null`: não dá para saber (ocupada, driver sem suporte) */
  txPending: (id: string) => invoke<boolean | null>("tx_pending", { id }),
  /** COMMIT (`commit`) ou ROLLBACK da transação aberta pelo usuário */
  txFinish: (id: string, commit: boolean) => invoke<void>("tx_finish", { id, commit }),
  /** `driver`: regras do dialeto (GO, DELIMITER, `\` só no MySQL, [ ] do SQL Server) */
  splitSql: (script: string, driver?: DriverKind | null) => invoke<Statement[]>("split_sql", { script, driver: driver ?? null }),
  /** só leitura no dialeto (mesma regra do perfil bloqueado no backend) */
  sqlReadOnly: (sqls: string[], driver?: DriverKind | null) => invoke<boolean>("sql_read_only", { sqls, driver: driver ?? null }),
  /** alguma instrução é UPDATE/DELETE sem WHERE (afeta a tabela inteira)? */
  sqlMissingWhere: (sqls: string[], driver?: DriverKind | null) => invoke<boolean>("sql_missing_where", { sqls, driver: driver ?? null }),
  /** `${var}` e `:param` de todas as instruções numa chamada só: [variáveis, parâmetros] */
  sqlPlaceholders: (sqls: string[]) => invoke<[string[], string[]]>("sql_placeholders", { sqls }),
  statementAt: (script: string, offset: number, driver?: DriverKind | null) =>
    invoke<Statement | null>("statement_at", { script, offset, driver: driver ?? null }),
};

/** offset em bytes UTF-8 (o Rust conta bytes, o editor conta UTF-16) */
export function byteOffset(text: string, charIndex: number): number {
  return new TextEncoder().encode(text.slice(0, charIndex)).length;
}

export function formatValue(v: Value): string {
  switch (v.t) {
    case "null": return "[NULL]";
    case "bytes": return `[${(v.v.length * 3) / 4 - (v.v.match(/=*$/)?.[0].length ?? 0)} bytes]`;
    default: return String(v.v);
  }
}

/** Nome qualificado para SELECT, a partir do caminho do navegador. */
export function qualifiedName(driver: DriverKind, path: string[], props: Record<string, string> = {}): string {
  const mysqlLike = driver === "mysql" || driver === "mariadb";
  if (driver === "db2i") {
    // nomes do IBM i são maiúsculos; naming=system usa BIBLIOTECA/ARQUIVO
    const q = (s: string) => (/^[A-Z#@$][A-Z0-9_#@$]*$/.test(s) ? s : '"' + s.replace(/"/g, '""') + '"');
    const sep = props.naming === "system" ? "/" : ".";
    return path.length >= 3 ? `${q(path[0])}${sep}${q(path[2])}` : q(path[path.length - 1]);
  }
  const q = (s: string) =>
    mysqlLike ? "`" + s.replace(/`/g, "``") + "`"
    : /^[a-z_][a-z0-9_]*$/.test(s) ? s : '"' + s.replace(/"/g, '""') + '"';
  // SQL Server, outro banco do servidor: [banco, schema, pasta, objeto]
  if (driver === "mssql" && path.length >= 4) {
    const b = (s: string) => "[" + s.replace(/]/g, "]]") + "]";
    return `${b(path[0])}.${b(path[1])}.${b(path[3])}`;
  }
  // [schema, pasta, objeto] ou, no SQLite, [pasta, objeto]
  return path.length >= 3 ? `${q(path[0])}.${q(path[2])}` : q(path[path.length - 1]);
}

/** Instrução que só lê? Usada para confirmar alterações em conexões de produção. */
export function isReadOnlySql(sql: string): boolean {
  const s = sql.replace(/^(\s|--[^\n]*\n|\/\*[\s\S]*?\*\/)+/, "").toLowerCase();
  return /^(select|show|explain|describe|desc|with|values|table|pragma)\b/.test(s)
    && !/\b(insert|update|delete|merge)\b/.test(s.startsWith("with") ? s : "");
}
