import { invoke } from "@tauri-apps/api/core";
import type { DriverKind } from "../api";

// comandos do editor (gui/src-tauri/src/{completion,history,scripts}.rs)

export interface MetaName { name: string; kind: "table" | "view" | "column"; detail: string | null }
export interface MetaNames { schemas: string[]; defaults: string[]; tables: Record<string, MetaName[]> }

export interface HistoryEntry {
  conn_id: string;
  conn_name: string;
  sql: string;
  at: number;
  duration_ms: number;
  rows: number | null;
  ok: boolean;
  error: string | null;
}

export interface ScriptFile {
  path: string; name: string; text: string;
  /** aberto de fora da pasta de scripts: original (a edição é numa cópia em Scripts) */
  copied_from?: string;
}

/** valor de `:param`: null, literal (como digitado) ou texto (entre aspas) */
export type ParamMode = "null" | "literal" | "text";
export interface ParamValue { value: string; mode: ParamMode }

export interface UserTemplate { name: string; abbr: string; dialect: string; body: string }

export type PlanFormat = "pg" | "mysql" | "text" | "sqlite";
export interface PlanResult { format: PlanFormat; raw: string; sql: string; elapsed_ms: number }

/** .sql da pasta de scripts do app */
export interface ScriptEntry { name: string; path: string; size: number; modified: number }

export const editorApi = {
  /** `fresh`: schemas cuja lista de tabelas deve vir do banco (não do cache em disco) */
  completionNames: (id: string, schemas: string[], refresh = false, fresh: string[] = []) =>
    invoke<MetaNames>("completion_names", { id, schemas, refresh, fresh }),
  /** `fresh`: busca no banco se o cache veio do disco */
  completionColumns: (id: string, schema: string, table: string, fresh = false) =>
    invoke<MetaName[]>("completion_columns", { id, schema, table, fresh }),
  historyList: (filter: string, limit = 500) => invoke<HistoryEntry[]>("history_list", { filter, limit }),
  historyClear: () => invoke<void>("history_clear"),
  scriptOpen: () => invoke<ScriptFile | null>("script_open"),
  scriptSave: (text: string, path: string | null, suggested: string | null) =>
    invoke<ScriptFile | null>("script_save", { text, path, suggested }),
  scriptsList: () => invoke<ScriptEntry[]>("scripts_list"),
  scriptsSearch: (q: string) => invoke<(ScriptEntry & { line: [number, string] | null })[]>("scripts_search", { q }),
  scriptsRead: (name: string) => invoke<ScriptFile>("scripts_read", { name }),
  scriptsWrite: (name: string, text: string, create: boolean) => invoke<ScriptFile>("scripts_write", { name, text, create }),
  scriptsRename: (name: string, newName: string) => invoke<ScriptFile>("scripts_rename", { name, newName }),
  scriptsDelete: (name: string) => invoke<void>("scripts_delete", { name }),
  scriptsOpenDir: () => invoke<void>("scripts_open_dir"),
  sqlVariables: (sql: string) => invoke<string[]>("sql_variables", { sql }),
  sqlSubstitute: (sql: string, values: Record<string, string>) => invoke<string>("sql_substitute", { sql, values }),
  sqlParams: (sql: string) => invoke<string[]>("sql_params", { sql }),
  sqlBindParams: (sql: string, values: Record<string, ParamValue>, driver: DriverKind | null) =>
    invoke<string>("sql_bind_params", { sql, values, driver }),
  templatesLoad: () => invoke<UserTemplate[]>("templates_load"),
  templatesSave: (list: UserTemplate[]) => invoke<void>("templates_save", { list }),
  explainPlan: (id: string, sql: string, analyze: boolean, allowWrite: boolean) =>
    invoke<PlanResult>("explain_plan", { id, sql, analyze, allowWrite }),
};
