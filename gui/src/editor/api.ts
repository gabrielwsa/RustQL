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

export interface ScriptFile { path: string; name: string; text: string }

/** valor de `:param`: null, literal (como digitado) ou texto (entre aspas) */
export type ParamMode = "null" | "literal" | "text";
export interface ParamValue { value: string; mode: ParamMode }

export interface UserTemplate { name: string; abbr: string; dialect: string; body: string }

export type PlanFormat = "pg" | "mysql" | "text" | "sqlite";
export interface PlanResult { format: PlanFormat; raw: string; sql: string; elapsed_ms: number }

export const editorApi = {
  completionNames: (id: string, schemas: string[], refresh = false) =>
    invoke<MetaNames>("completion_names", { id, schemas, refresh }),
  completionColumns: (id: string, schema: string, table: string) =>
    invoke<MetaName[]>("completion_columns", { id, schema, table }),
  historyList: (filter: string, limit = 500) => invoke<HistoryEntry[]>("history_list", { filter, limit }),
  historyClear: () => invoke<void>("history_clear"),
  scriptOpen: () => invoke<ScriptFile | null>("script_open"),
  scriptSave: (text: string, path: string | null, suggested: string | null) =>
    invoke<ScriptFile | null>("script_save", { text, path, suggested }),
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
