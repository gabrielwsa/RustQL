// condições SQL do menu Filtrar (aba de dados filtra no servidor)
import type { DriverKind, Value } from "../api";
import { quoteIdent, searchText, sqlLiteral } from "./format";
import type { FilterOp } from "./view";

const NUM_TYPE = /int|serial|float|double|real|numeric|decimal|number|money|^dec|^bit$/i;
const NUM_RE = /^\s*[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?\s*$/;
const TEMPORAL = /date|time/i;

/** nome da coluna no SQL; no IBM i nomes simples maiúsculos vão sem aspas */
export function colIdent(d: DriverKind | null | undefined, name: string): string {
  if ((d === "db2i" || d === "db2") && /^[A-Z#@$][A-Z0-9_#@$]*$/.test(name)) return name;
  return quoteIdent(d ?? "postgres", name);
}

/** literal para comparar; texto numérico em coluna numérica vai sem aspas */
export function filterLiteral(d: DriverKind | null | undefined, typeName: string, v: Value): string {
  if (v.t === "text" && NUM_TYPE.test(typeName) && NUM_RE.test(v.v)) return v.v.trim();
  return sqlLiteral(d ?? "postgres", v);
}

/** LIKE só faz sentido em texto */
export const likeable = (typeName: string, v: Value) => v.t === "text" && !NUM_TYPE.test(typeName) && !TEMPORAL.test(typeName);

const OPS: Record<Exclude<FilterOp, "null" | "notnull" | "like">, string> = { eq: "=", ne: "<>", gt: ">", lt: "<" };

/** condição SQL do filtro */
export function condition(d: DriverKind | null | undefined, col: { name: string; type_name: string }, op: FilterOp, v: Value): string {
  const c = colIdent(d, col.name);
  if (op === "null" || (op === "eq" && v.t === "null")) return `${c} IS NULL`;
  if (op === "notnull" || (op === "ne" && v.t === "null")) return `${c} IS NOT NULL`;
  if (op === "like") return `${c} LIKE ${sqlLiteral(d ?? "postgres", { t: "text", v: `%${searchText(v)}%` })}`;
  return `${c} ${OPS[op]} ${filterLiteral(d, col.type_name, v)}`;
}

/** rótulo curto do filtro (menu e chips) */
export function filterLabel(op: FilterOp, v: Value | null): string {
  const s = v ? searchText(v) : "";
  const cut = s.length > 30 ? s.slice(0, 30) + "..." : s;
  switch (op) {
    case "null": return "IS NULL";
    case "notnull": return "IS NOT NULL";
    case "like": return `LIKE '%${cut}%'`;
    default: return `${OPS[op]} ${v?.t === "text" ? `'${cut}'` : cut}`;
  }
}
