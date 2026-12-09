import { invoke } from "@tauri-apps/api/core";
import { ConnectionConfig, DriverKind } from "../api";

// espelha core/src/ddlgen.rs
export interface TypeInfo { name: string; params: string | null; default_params: string | null; suffix: string | null }

export interface ColumnDef {
  name: string;
  data_type: string;
  params: string;
  nullable: boolean;
  default: string | null;
  pk: boolean;
  comment: string | null;
  /** complemento do tipo vindo do catálogo (CCSID 37, unsigned); null = o da lista */
  suffix?: string | null;
}

type S = string | null;
export type DdlOp =
  | { op: "create_table"; schema: S; name: string; columns: ColumnDef[]; system_name: S; comment: S }
  | { op: "add_column"; schema: S; table: string; column: ColumnDef }
  | { op: "drop_column"; schema: S; table: string; column: string; cascade: boolean }
  | { op: "rename_column"; schema: S; table: string; column: string; new_name: string }
  | { op: "alter_column"; schema: S; table: string; from: ColumnDef; to: ColumnDef; from_type: S; extra: S;
      from_charset?: S; from_collation?: S; generation_expr?: S }
  | { op: "rename_table"; schema: S; table: string; new_name: string }
  | { op: "set_table_prop"; schema: S; table: string; prop: string; value: S }
  | { op: "drop_table"; schema: S; name: string; view: boolean; cascade: boolean }
  | { op: "create_index"; schema: S; table: string; name: string; columns: string[]; unique: boolean }
  | { op: "drop_index"; schema: S; table: string; name: string }
  | { op: "create_schema"; name: string }
  | { op: "truncate"; schema: S; table: string };

export const objectsApi = {
  types: (driver: DriverKind) => invoke<TypeInfo[]>("ddl_types", { driver }),
  script: (connId: string, op: DdlOp) => invoke<string[]>("ddl_script", { connId, op }),
  /** roda o script: transação onde o DDL é transacional, senão para no 1º erro */
  apply: (connId: string, stmts: string[]) => invoke<ScriptRun>("ddl_apply", { connId, stmts }),
};

/** espelha core::ddlgen::ScriptRun */
export interface ScriptRun { done: number; total: number; transactional: boolean; in_user_tx: boolean; user_tx_lost?: boolean; error: string | null }

/** bancos com gerador de DDL (core::ddlgen) */
export const ddlSupported = (d: DriverKind) => ["postgres", "mysql", "mariadb", "sqlite", "db2i"].includes(d);

/** script para preview/editor: instruções terminadas em `;` */
export const joinScript = (stmts: string[]) => stmts.map((s) => s + ";").join("\n\n");

export type ObjAction =
  | "createTable" | "createSchema" | "renameTable" | "dropTable" | "dropView" | "truncate"
  | "addColumn" | "createIndex" | "renameColumn" | "dropColumn" | "dropIndex";

/** Diálogo pedido pelo navegador: ação + alvo extraído do caminho. */
export interface ObjTarget {
  conn: ConnectionConfig;
  action: ObjAction;
  schema: string | null;
  table?: string;
  column?: string;
  index?: string;
  /** prefixo do caminho até o schema ([] no SQLite) */
  base: string[];
}

const MS_FOLDERS = ["tables", "views", "functions", "procedures", "sequences"];

/** Caminho do navegador -> schema + resto (SQLite não tem schema). SQL Server: a árvore
 * traz o banco na frente (`[banco, schema, pasta, ...]`, N6); o caminho antigo
 * `[schema, pasta, ...]` (busca, Ctrl+clique) continua valendo. */
export function splitPath(conn: ConnectionConfig, path: string[]): { schema: string | null; base: string[]; rest: string[] } {
  if (conn.driver === "sqlite") return { schema: null, base: [], rest: path };
  if (conn.driver === "mssql" && path.length >= 2 && !MS_FOLDERS.includes(path[1])) {
    return { schema: path[1], base: path.slice(0, 2), rest: path.slice(2) };
  }
  return { schema: path[0] ?? null, base: path.slice(0, 1), rest: path.slice(1) };
}

export const DANGER: ObjAction[] = ["dropTable", "dropView", "truncate", "dropColumn", "dropIndex"];
