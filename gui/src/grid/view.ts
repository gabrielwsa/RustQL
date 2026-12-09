import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
// ordenação, filtro e seleção do grid (só sobre as linhas já carregadas)
import { invoke } from "@tauri-apps/api/core";
import type { DriverKind, QueryResult, Value } from "../api";
import { searchText } from "./format";

export type SortDir = "asc" | "desc";
export interface Sort { col: number; dir: SortDir }
/** filtro por valor (cliente): mesmas operações do menu Filtrar */
export type FilterOp = "eq" | "ne" | "gt" | "lt" | "like" | "null" | "notnull";
export interface ValueFilter { col: number; op: FilterOp; value: Value }

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

function num(v: Value): number | null {
  if (v.t === "int") return v.v;
  if (v.t === "float") return typeof v.v === "number" ? v.v : Number(v.v);
  if (v.t === "bool") return v.v ? 1 : 0;
  // texto numérico (DECIMAL costuma vir como texto) ordena como número
  if (v.t === "text" && /^\s*[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?\s*$/.test(v.v)) return Number(v.v);
  return null;
}

/** compara dois valores não nulos */
export function compareValues(a: Value, b: Value): number {
  const x = num(a), y = num(b);
  if (x != null && y != null) return x - y;
  return collator.compare(a.t === "bytes" ? a.v : searchText(a), b.t === "bytes" ? b.v : searchText(b));
}

export function sameValue(a: Value, b: Value): boolean {
  if (a.t === "null" || b.t === "null") return a.t === b.t;
  return "v" in a && "v" in b && String(a.v) === String(b.v);
}

/** a linha passa no filtro? NULL só casa com IS NULL (igual ao SQL) */
export function matchFilter(v: Value, f: ValueFilter): boolean {
  if (f.op === "null") return v.t === "null";
  if (v.t === "null") return false;
  switch (f.op) {
    case "notnull": return true;
    case "eq": return sameValue(v, f.value);
    case "ne": return !sameValue(v, f.value);
    case "gt": return f.value.t !== "null" && compareValues(v, f.value) > 0;
    case "lt": return f.value.t !== "null" && compareValues(v, f.value) < 0;
    case "like": return searchText(v).toLowerCase().includes(searchText(f.value).toLowerCase());
  }
}

/** índices das linhas visíveis, já filtradas e ordenadas; NULL sempre no fim */
export function buildView(rows: Value[][], quick: string, filters: ValueFilter[], sort: Sort | null): number[] {
  const q = quick.trim().toLowerCase();
  let idx: number[] = [];
  for (let i = 0; i < rows.length; i++) {
    const r = rows[i];
    if (filters.some((f) => !matchFilter(r[f.col], f))) continue;
    if (q && !r.some((v) => searchText(v).toLowerCase().includes(q))) continue;
    idx.push(i);
  }
  if (sort) {
    const { col, dir } = sort;
    const sign = dir === "asc" ? 1 : -1;
    idx = idx.sort((i, j) => {
      const a = rows[i][col], b = rows[j][col];
      if (a.t === "null" || b.t === "null") return a.t === b.t ? i - j : a.t === "null" ? 1 : -1;
      return sign * compareValues(a, b) || i - j;
    });
  }
  return idx;
}

/** retângulo de células, em índices da visão */
export interface Rect { r0: number; c0: number; r1: number; c1: number }

export const norm = (a: { r: number; c: number }, b: { r: number; c: number }): Rect => ({
  r0: Math.min(a.r, b.r), r1: Math.max(a.r, b.r), c0: Math.min(a.c, b.c), c1: Math.max(a.c, b.c),
});

export const inRects = (rects: Rect[], r: number, c: number) =>
  rects.some((x) => r >= x.r0 && r <= x.r1 && c >= x.c0 && c <= x.c1);

/** linhas e colunas tocadas pela seleção, em ordem */
export function selectionAxes(rects: Rect[]): { rows: number[]; cols: number[] } {
  const rs = new Set<number>(), cs = new Set<number>();
  for (const x of rects) {
    for (let r = x.r0; r <= x.r1; r++) rs.add(r);
    for (let c = x.c0; c <= x.c1; c++) cs.add(c);
  }
  return { rows: [...rs].sort((a, b) => a - b), cols: [...cs].sort((a, b) => a - b) };
}

export async function writeClipboard(text: string): Promise<void> {
  try {
    // pelo lado nativo: o navigator.clipboard do WebKitGTK falha em silêncio
    await writeText(text);
  } catch {
    // WebKitGTK sem permissão: cai no execCommand
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    ta.remove();
    if (!ok) throw new Error("clipboard");
  }
}

export async function readClipboard(): Promise<string> {
  // pelo lado nativo (capability clipboard-manager:allow-read-text)
  try {
    return await readText();
  } catch {
    return await navigator.clipboard.readText();
  }
}

/** TSV da área de transferência em linhas e campos; aceita campos entre aspas */
export function parseTsv(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [], field = "", i = 0, quoted = false;
  const s = text.replace(/\r\n?/g, "\n");
  while (i < s.length) {
    const ch = s[i];
    if (quoted) {
      if (ch === '"' && s[i + 1] === '"') { field += '"'; i += 2; continue; }
      if (ch === '"') { quoted = false; i++; continue; }
      field += ch; i++; continue;
    }
    if (ch === '"' && field === "") { quoted = true; i++; continue; }
    if (ch === "\t") { row.push(field); field = ""; i++; continue; }
    if (ch === "\n") { row.push(field); rows.push(row); row = []; field = ""; i++; continue; }
    field += ch; i++;
  }
  if (field !== "" || row.length) { row.push(field); rows.push(row); }
  return rows;
}

export type ExportFormat = "csv" | "json" | "sql" | "markdown" | "xlsx";

export const exportResult = (req: {
  path: string;
  format: ExportFormat;
  table: string | null;
  dialect: DriverKind | null;
  columns: QueryResult["columns"];
  rows: Value[][];
  /** `confirmed`: o usuário confirmou o filtro que altera dados (N2) */
  rerun: { id: string; sql: string; filter?: string | null; confirmed?: boolean } | null;
}) => invoke<{ rows: number; elapsed_ms: number }>("export_result", { req });
