import { invoke } from "@tauri-apps/api/core";
import { ObjectKind } from "../api";

// espelha core/src/entity.rs
export interface EntityColumn {
  name: string;
  data_type: string;
  nullable: boolean;
  default: string | null;
  comment: string | null;
  position: number;
  pk: boolean;
  /** gerada pelo banco (IDENTITY ALWAYS, calculada): não entra no INSERT/UPDATE */
  generated?: boolean;
  /** MySQL: auto_increment, on update ..., VIRTUAL GENERATED, INVISIBLE */
  extra?: string | null;
  /** MySQL: charset/collation da coluna e expressão de coluna gerada (o ALTER mantém) */
  charset?: string | null;
  collation?: string | null;
  generation_expr?: string | null;
}

export interface EntityIndex { name: string; unique: boolean; columns: string[]; kind: string | null }

export type ConstraintKind = "pk" | "unique" | "check" | "fk";

export interface EntityConstraint { name: string; kind: ConstraintKind; columns: string[]; definition: string | null }

export interface EntityForeignKey {
  name: string;
  schema: string | null;
  table: string;
  columns: string[];
  ref_schema: string | null;
  ref_table: string;
  ref_columns: string[];
  on_update: string | null;
  on_delete: string | null;
}

export interface EntityTrigger { name: string; timing: string; event: string; definition: string | null }

export interface Entity {
  kind: ObjectKind;
  schema: string | null;
  name: string;
  properties: [string, string][];
  columns: EntityColumn[];
  indexes: EntityIndex[];
  constraints: EntityConstraint[];
  foreign_keys: EntityForeignKey[];
  references: EntityForeignKey[];
  triggers: EntityTrigger[];
}

export const entityApi = {
  get: (connId: string, path: string[]) => invoke<Entity>("object_entity", { connId, path }),
};

/** chave da propriedade do ConnectionConfig com o filtro de schemas */
export const SCHEMA_FILTER = "schema_filter";

/** caminho de tabela/view: [schema, pasta, nome] ou, no SQLite, [pasta, nome] */
export function isEntityPath(path: string[]): boolean {
  const f = path.length >= 2 ? path[path.length - 2] : "";
  return f === "tables" || f === "views";
}

/** bytes em texto curto (o PostgreSQL já manda formatado) */
export function humanSize(v: string): string {
  if (!/^\d+$/.test(v)) return v;
  let n = Number(v);
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  return `${i ? n.toFixed(1) : n} ${units[i]}`;
}
