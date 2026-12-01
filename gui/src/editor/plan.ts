// Plano de execução: texto cru do banco -> árvore (PostgreSQL, MySQL/MariaDB, SQLite).
// Sem dependências: os testes rodam com `node gui/tests/plan.test.ts`.

export type PlanFormat = "pg" | "mysql" | "text" | "sqlite";

export interface PlanNode {
  /** tipo do nó (Seq Scan, ref, SCAN t...) */
  label: string;
  /** tabela / índice */
  relation?: string;
  /** custo estimado */
  cost?: string;
  /** linhas estimadas */
  rows?: string;
  /** tempo/linhas reais (com Analisar) */
  actual?: string;
  /** condições e observações */
  extra: string[];
  /** leitura completa da tabela */
  warn: boolean;
  children: PlanNode[];
}

export interface ParsedPlan {
  nodes: PlanNode[];
  /** tempos totais etc. */
  summary: string[];
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type J = any;

const isObj = (v: unknown): v is Record<string, J> => typeof v === "object" && v !== null && !Array.isArray(v);
const num = (v: unknown) => (typeof v === "number" ? String(Math.round(v * 1000) / 1000) : v == null ? undefined : String(v));

export function parsePlan(format: PlanFormat, raw: string): ParsedPlan {
  switch (format) {
    case "pg": return parsePg(JSON.parse(raw));
    case "mysql": return parseMy(JSON.parse(raw));
    case "sqlite": return parseSqlite(JSON.parse(raw));
    case "text": return parseTextTree(raw);
  }
}

// ---------- PostgreSQL ----------

const PG_EXTRA = ["Index Cond", "Recheck Cond", "Hash Cond", "Merge Cond", "Join Filter", "Filter", "Sort Key",
  "Group Key", "Rows Removed by Filter", "Rows Removed by Join Filter", "Subplan Name", "CTE Name"];

function pgNode(n: J): PlanNode {
  let label = String(n["Node Type"] ?? "?");
  if (n["Join Type"] && n["Node Type"] !== "Hash") label += ` ${n["Join Type"]}`;
  if (n["Strategy"] && n["Strategy"] !== "Plain") label += ` (${n["Strategy"]})`;
  const rel: string[] = [];
  if (n["Relation Name"]) {
    const full = (n["Schema"] ? `${n["Schema"]}.` : "") + n["Relation Name"];
    rel.push(n["Alias"] && n["Alias"] !== n["Relation Name"] ? `${full} ${n["Alias"]}` : full);
  }
  if (n["Function Name"]) rel.push(`${n["Function Name"]}()`);
  if (n["Index Name"]) rel.push(`idx ${n["Index Name"]}`);
  let actual: string | undefined;
  if (n["Actual Loops"] === 0) actual = "never executed";
  else if (n["Actual Total Time"] != null) {
    actual = `${num(n["Actual Startup Time"])}..${num(n["Actual Total Time"])} ms, rows=${n["Actual Rows"]}`
      + (n["Actual Loops"] > 1 ? ` x${n["Actual Loops"]}` : "");
  }
  const extra = PG_EXTRA.filter((k) => n[k] != null && n[k] !== 0)
    .map((k) => `${k}: ${Array.isArray(n[k]) ? n[k].join(", ") : n[k]}`);
  return {
    label,
    relation: rel.join(" ") || undefined,
    cost: n["Total Cost"] != null ? `${num(n["Startup Cost"])}..${num(n["Total Cost"])}` : undefined,
    rows: num(n["Plan Rows"]),
    actual,
    extra,
    warn: n["Node Type"] === "Seq Scan",
    children: Array.isArray(n["Plans"]) ? n["Plans"].map(pgNode) : [],
  };
}

function parsePg(j: J): ParsedPlan {
  const list: J[] = Array.isArray(j) ? j : [j];
  const nodes: PlanNode[] = [];
  const summary: string[] = [];
  for (const q of list) {
    if (!isObj(q) || !isObj(q["Plan"])) throw new Error("plano PostgreSQL inesperado");
    nodes.push(pgNode(q["Plan"]));
    for (const k of ["Planning Time", "Execution Time"]) if (q[k] != null) summary.push(`${k}: ${num(q[k])} ms`);
  }
  return { nodes, summary };
}

// ---------- MySQL / MariaDB (FORMAT=JSON) ----------

// chaves que não viram nós
const MY_SKIP = new Set(["cost_info", "used_columns", "possible_keys", "used_key_parts", "ref", "r_engine_stats",
  "query_optimization", "message", "key_length", "attached_condition", "range_checked_for_each_record",
  "estimated_rows", "r_rows", "rows"]);
const MY_EXTRA = ["key", "possible_keys", "attached_condition", "sort_key", "message", "index_condition", "using_index",
  "using_filesort", "using_temporary_table", "using_join_buffer", "filtered", "r_filtered", "operation"];

function myExtra(o: Record<string, J>): string[] {
  return MY_EXTRA.filter((k) => o[k] != null && o[k] !== false)
    .map((k) => (o[k] === true ? k : `${k}: ${Array.isArray(o[k]) ? o[k].join(", ") : o[k]}`));
}

function myCost(o: Record<string, J>): string | undefined {
  const c = o.cost_info;
  if (isObj(c)) return num(c.prefix_cost ?? c.query_cost ?? c.sort_cost);
  return num(o.cost ?? o.estimated_total_cost);
}

function myActual(o: Record<string, J>): string | undefined {
  const time = o.r_total_time_ms ?? (o.r_table_time_ms != null ? o.r_table_time_ms + (o.r_other_time_ms ?? 0) : undefined);
  const parts: string[] = [];
  if (time != null) parts.push(`${num(time)} ms`);
  if (o.r_rows != null) parts.push(`rows=${num(o.r_rows)}`);
  if (o.r_loops != null && o.r_loops !== 1) parts.push(`x${o.r_loops}`);
  return parts.length ? parts.join(", ") : undefined;
}

function myNode(key: string, o: Record<string, J>): PlanNode {
  const children = myChildren(o);
  if (o.table_name != null) {
    const access = o.access_type != null ? String(o.access_type) : "table";
    const temp = String(o.table_name).startsWith("<");
    return {
      label: key === "table" ? access : `${key.replace(/_/g, " ")} ${access}`,
      relation: String(o.table_name),
      cost: myCost(o),
      rows: num(o.rows_examined_per_scan ?? o.rows ?? o.estimated_rows),
      actual: myActual(o),
      extra: myExtra(o),
      warn: !temp && (access === "ALL" || access === "table"),
      children,
    };
  }
  const id = o.select_id != null ? ` #${o.select_id}` : "";
  return {
    label: (o.operation && key !== "query_block" ? String(o.operation) : key.replace(/_/g, " ")) + id,
    cost: myCost(o),
    rows: num(o.estimated_rows),
    actual: myActual(o),
    extra: myExtra(o).filter((e) => !e.startsWith("operation") || key === "query_block"),
    warn: false,
    children,
  };
}

function myValue(key: string, v: J): PlanNode[] {
  if (Array.isArray(v)) {
    // itens podem ser o próprio nó (v2: inputs) ou um invólucro {table: ...}
    return v.filter(isObj).flatMap((it) => (it.table_name != null || it.operation != null ? [myNode(key, it)] : myChildren(it)));
  }
  return isObj(v) ? [myNode(key, v)] : [];
}

function myChildren(o: Record<string, J>): PlanNode[] {
  return Object.entries(o).filter(([k]) => !MY_SKIP.has(k)).flatMap(([k, v]) => myValue(k, v));
}

function parseMy(j: J): ParsedPlan {
  if (!isObj(j)) throw new Error("plano MySQL inesperado");
  const summary: string[] = [];
  const opt = j.query_optimization;
  if (isObj(opt) && opt.r_total_time_ms != null) summary.push(`optimization: ${num(opt.r_total_time_ms)} ms`);
  const nodes = j.query_block != null || j.table_name != null || j.operation != null
    ? (j.query_block != null ? myValue("query_block", j.query_block) : [myNode("query", j)])
    : myChildren(j);
  return { nodes, summary };
}

// ---------- MySQL EXPLAIN ANALYZE (texto em árvore) ----------

function parseTextTree(raw: string): ParsedPlan {
  const root: PlanNode[] = [];
  const stack: { depth: number; node: PlanNode }[] = [];
  for (const line of raw.split("\n")) {
    const m = /^(\s*)-> (.*)$/.exec(line);
    if (!m) continue;
    const depth = m[1].length;
    let text = m[2];
    const actual = /\s*\((actual [^)]*|never executed)\)/.exec(text);
    if (actual) text = text.replace(actual[0], "");
    const cost = /\s*\(cost=([^\s)]+)(?: rows=([^\s)]+))?\)/.exec(text);
    if (cost) text = text.replace(cost[0], "");
    const node: PlanNode = {
      label: text.trim(),
      cost: cost?.[1],
      rows: cost?.[2],
      actual: actual?.[1].replace(/^actual /, ""),
      extra: [],
      warn: /^Table scan\b/.test(text),
      children: [],
    };
    while (stack.length && stack[stack.length - 1].depth >= depth) stack.pop();
    (stack.length ? stack[stack.length - 1].node.children : root).push(node);
    stack.push({ depth, node });
  }
  return { nodes: root, summary: [] };
}

// ---------- SQLite (EXPLAIN QUERY PLAN) ----------

function parseSqlite(rows: J): ParsedPlan {
  if (!Array.isArray(rows)) throw new Error("plano SQLite inesperado");
  const byId = new Map<number, PlanNode>();
  const root: PlanNode[] = [];
  for (const r of rows) {
    const detail = String(r.detail ?? "");
    const node: PlanNode = {
      label: detail,
      extra: [],
      // SCAN sem índice = leitura da tabela inteira
      warn: /^SCAN /.test(detail) && !/ USING (COVERING )?INDEX /.test(detail + " ") && !/^SCAN CONSTANT/.test(detail),
      children: [],
    };
    byId.set(Number(r.id), node);
    (byId.get(Number(r.parent))?.children ?? root).push(node);
  }
  return { nodes: root, summary: [] };
}
