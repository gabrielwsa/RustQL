// Verificação do SQL enquanto digita (sublinhado no editor):
// - sintaxe simples: aspa sem fechar, parêntese sem par, vírgula sobrando antes de FROM/WHERE/...
// - com a conexão aberta: tabela que não existe no schema e coluna que não existe na tabela
//   (alias.coluna) ou em nenhuma tabela da consulta (coluna sem prefixo, só quando todas as
//   tabelas da instrução foram encontradas).
// Na dúvida não marca nada: só aponta o que dá para confirmar pelos metadados.
import { forceLinting, linter, type Diagnostic } from "@codemirror/lint";
import { api } from "../api";
import { StateEffect } from "@codemirror/state";
import { ViewPlugin, type EditorView } from "@codemirror/view";
import { cmDialect } from "./dialects";
import { columns, ensureMeta, find, load, markStale, needsVerify, norm, type CompletionEnv, type Meta } from "./completion";
import { eClosed, tableRefs, tokenize, unquote, type NamePart, type TableRef, type Tok } from "./sqlparse";
import { t } from "../i18n";

// palavras que não são colunas, além das do dialeto
const EXTRA = new Set(`null true false unknown current day days month months year years hour hours minute minutes second
  seconds microsecond microseconds ur cs rs rr nc rows row only first next dual rownum sysdate systimestamp level
  asc desc nulls last localtime localtimestamp current_date current_time current_timestamp current_user session_user
  user default excluded new old inserted deleted
  unbounded preceding following ties auto raw path skip locked share nowait partition nocase rtrim explicit
  elements base64 root include_null_values without_array_wrapper absent ordinality nested exists error empty
  groups range exclude others`.split(/\s+/)); // (BT5) palavras que faltam na lista de alguns dialetos
// (BT5) colunas de sistema (PG, SQLite): existem sem aparecer no catálogo
const SYS_COLS = new Set(["rowid", "_rowid_", "oid", "xmin", "xmax", "cmin", "cmax", "ctid", "tableoid"]);
// (BT5) a palavra depois destas é collation, charset ou janela, não coluna
const NAME_AFTER = new Set(["collate", "using", "over", "window"]);
// (BT5) 1º argumento é unidade de data (dd, yy, mi...), não coluna
const DATE_FNS = new Set(["dateadd", "datediff", "datediff_big", "datepart", "datename", "datetrunc", "date_bucket",
  "timestampadd", "timestampdiff", "extract"]);
// depois destas, uma vírgula está sobrando
const AFTER_COMMA_BAD = new Set(["from", "where", "group", "order", "having", "union", "limit", "into"]);
// quantas tabelas novas busca no banco por passada (o resto vem nas próximas, já em cache)
const MAX_FETCH = 15;

const lower = (x: Tok) => x.text.toLowerCase();
const isName = (x: Tok | undefined) => !!x && (x.k === "word" || x.k === "quoted");
const sep = (x: Tok | undefined, sys: boolean) => !!x && x.k === "punct" && (x.text === "." || (sys && x.text === "/"));
const same = (a: NamePart, b: NamePart) => (a.quoted || b.quoted ? a.name === b.name : a.name.toLowerCase() === b.name.toLowerCase());
const fmt = (s: string, ...a: string[]) => a.reduce((r, v, i) => r.replace(`{${i}}`, v), s);

function dialectWords(env: CompletionEnv): Set<string> {
  const d = cmDialect(env.driver) as unknown as { dialect: { words: Record<string, number> } };
  return new Set(Object.keys(d.dialect?.words ?? {}).map((w) => w.toLowerCase()));
}

/** offset em bytes (UTF-8, como o backend devolve) -> índice no texto JS */
function byteIndex(s: string): (b: number) => number {
  const map: number[] = [];
  let b = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.codePointAt(i)!;
    const n = c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
    for (let k = 0; k < n; k++) map[b + k] = i;
    b += n;
    if (c >= 0x10000) i++;
  }
  return (x) => (x >= b ? s.length : map[x]);
}

/**
 * Instruções como o editor executa (mesma divisão do Ctrl+Enter: `;`, linha em branco,
 * SELECT/UPDATE... no começo da linha), cada uma com seus tokens sem comentário.
 */
async function splitStatements(doc: string, toks: Tok[], env: CompletionEnv): Promise<Tok[][]> {
  let ranges: [number, number][];
  try {
    const st = await api.splitSql(doc, env.driver);
    const at = byteIndex(doc);
    const seen = new Set<number>();
    ranges = st.filter((x) => !seen.has(x.start) && seen.add(x.start)).map((x) => [at(x.start), at(x.end)]);
  } catch {
    return statements(toks);
  }
  const code = toks.filter((x) => x.k !== "comment" && !(x.k === "punct" && x.text === ";"));
  const out: Tok[][] = [];
  let i = 0;
  for (const [a, b] of ranges) {
    while (i < code.length && code[i].from < a) i++;
    const cur: Tok[] = [];
    while (i < code.length && code[i].from < b) cur.push(code[i++]);
    if (cur.length) out.push(cur);
  }
  return out;
}

/** Instruções (tokens sem comentário), separadas por `;` (sem o backend). */
function statements(toks: Tok[]): Tok[][] {
  const out: Tok[][] = [];
  let cur: Tok[] = [];
  for (const x of toks) {
    if (x.k === "comment") continue;
    if (x.k === "punct" && x.text === ";") { if (cur.length) out.push(cur); cur = []; continue; }
    cur.push(x);
  }
  if (cur.length) out.push(cur);
  return out;
}

/** Erros que não dependem do banco. */
function syntax(stmt: Tok[], out: Diagnostic[]) {
  const open: Tok[] = [];
  for (let i = 0; i < stmt.length; i++) {
    const x = stmt[i];
    if ((x.k === "string" || x.k === "quoted")) {
      const q = x.text[0];
      const bad = x.k === "string" && /^[Ee]'/.test(x.text) ? !eClosed(x.text) : x.text.length < 2 || !x.text.endsWith(q);
      if (bad) out.push({ from: x.from, to: x.to, severity: "error", message: t.lintUnclosed });
      continue;
    }
    if (x.k !== "punct") continue;
    if (x.text === "(") open.push(x);
    else if (x.text === ")") {
      if (!open.pop()) out.push({ from: x.from, to: x.to, severity: "error", message: t.lintParen });
    } else if (x.text === ",") {
      const n = stmt[i + 1];
      const bad = !n ? "" : n.k === "punct" && (n.text === "," || n.text === ")") ? n.text
        : n.k === "word" && AFTER_COMMA_BAD.has(lower(n)) ? n.text.toUpperCase() : null;
      if (bad !== null) out.push({ from: x.from, to: x.to, severity: "error", message: bad ? fmt(t.lintComma, bad) : t.lintCommaEnd });
    }
  }
  for (const x of open) out.push({ from: x.from, to: x.to, severity: "error", message: t.lintParen });
}

type Found = { schema: string; table: string; cols: string[] | null };

/** Tabela da referência: encontrada, "missing" (schema conhecido, tabela não) ou null (não dá para saber). */
async function lookup(env: CompletionEnv, m: Meta, parts: NamePart[], budget: { n: number }): Promise<Found | "missing" | null> {
  if (!parts.length) return null;
  const tname = norm(env.driver, parts[parts.length - 1]);
  const pick = (schema: string): Found | null => {
    const hit = find((m.tables.get(schema) ?? []).map((x) => x.name), tname);
    return hit ? { schema, table: hit, cols: null } : null;
  };
  let f: Found | null = null;
  if (parts.length >= 2) {
    const s = find(m.schemas, norm(env.driver, parts[parts.length - 2]));
    if (!s) return null;
    if (!m.tables.has(s)) await load(env.connId!, m, [s]);
    const list = m.tables.get(s);
    if (!list?.length) return null;
    f = pick(s);
    if (!f) {
      // a lista pode ter vindo do disco ou ser de antes de um CREATE feito agora: confirma
      // no banco antes de acusar (no máximo a cada poucos segundos por schema)
      const k = "t\u0000" + s;
      if (needsVerify(m, k)) {
        try { await load(env.connId!, m, [s], false, [s]); m.verified.set(k, Date.now()); } catch { return null; }
        f = pick(s);
      }
      if (!f) return "missing";
    }
  } else {
    for (const s of m.defaults) if ((f = pick(s))) break;
    if (!f) return null;
  }
  const key = f.schema + "\u0000" + f.table;
  if (m.columns.has(key) || budget.n-- > 0) {
    try { f.cols = (await columns(env, m, f.schema, f.table)).map((c) => c.name); } catch { f.cols = null; }
  }
  return f;
}

/**
 * Colunas confirmadas no banco (de novo só depois de alguns segundos): o cache pode ter vindo
 * do disco ou ser de antes de um ALTER. false = não deu para confirmar (sessão ocupada...):
 * melhor não acusar.
 */
async function verify(env: CompletionEnv, m: Meta, fs: Found[]): Promise<boolean> {
  for (const f of fs) {
    const key = "c\u0000" + f.schema + "\u0000" + f.table;
    if (!needsVerify(m, key)) continue;
    try {
      f.cols = (await columns(env, m, f.schema, f.table, true)).map((c) => c.name);
      m.verified.set(key, Date.now());
    } catch { return false; }
  }
  return true;
}

/** Posição do nome da tabela no texto (para sublinhar), procurando a sequência de partes. */
function refSpan(stmt: Tok[], r: TableRef, sys: boolean): { from: number; to: number } | null {
  const n = r.parts.length;
  for (let i = 0; i + (n - 1) * 2 < stmt.length; i++) {
    let ok = true;
    for (let k = 0; k < n && ok; k++) {
      const x = stmt[i + k * 2];
      ok = isName(x) && same({ name: unquote(x.text), quoted: x.k === "quoted" }, r.parts[k]) && (k === 0 || sep(stmt[i + k * 2 - 1], sys));
    }
    if (ok && !sep(stmt[i - 1], sys)) return { from: stmt[i].from, to: stmt[i + (n - 1) * 2].to };
  }
  return null;
}

async function semantic(env: CompletionEnv, m: Meta, stmt: Tok[], words: Set<string>, budget: { n: number }, out: Diagnostic[]) {
  const sys = env.systemNaming;
  const refs = tableRefs(stmt, sys);
  if (!refs.length) return;
  const first = stmt[0]?.k === "word" ? lower(stmt[0]) : "";
  // nomes do WITH (CTE): não são tabelas do banco
  const ctes = new Set<string>();
  for (let i = 0; i + 2 < stmt.length; i++)
    if (isName(stmt[i]) && stmt[i + 1]?.k === "word" && lower(stmt[i + 1]) === "as" && stmt[i + 2]?.text === "("
      && (i === 1 || stmt[i - 1]?.text === ",")) ctes.add(unquote(stmt[i].text).toLowerCase());

  const found = new Map<TableRef, Found | "missing" | null>();
  for (const r of refs) {
    if (r.subquery || (r.parts.length === 1 && ctes.has(r.parts[0].name.toLowerCase()))) { found.set(r, null); continue; }
    const f = await lookup(env, m, r.parts, budget);
    found.set(r, f);
    if (f === "missing") {
      const sp = refSpan(stmt, r, sys);
      const schema = r.parts[r.parts.length - 2].name;
      if (sp) out.push({ ...sp, severity: "error", message: fmt(t.lintNoTable, r.parts[r.parts.length - 1].name, schema) });
    }
  }

  // nomes que pertencem às referências de tabela (não são colunas)
  const refNames = new Set<string>();
  for (const r of refs) { for (const p of r.parts) refNames.add(p.name.toLowerCase()); if (r.alias) refNames.add(r.alias.name.toLowerCase()); }

  // alias.coluna / tabela.coluna. O mesmo alias pode aparecer em escopos diferentes (subconsulta,
  // CTE): se algum deles não é uma tabela conhecida (CTE, subconsulta), não dá para julgar.
  const byQual = (q: NamePart): Found[] | null => {
    const rs = refs.filter((x) => (x.alias && same(x.alias, q)) || (!x.alias && x.parts.length && same(x.parts[x.parts.length - 1], q)));
    if (!rs.length) return null;
    const out: Found[] = [];
    for (const r of rs) {
      const f = found.get(r);
      if (!f || f === "missing" || !f.cols) return null;
      out.push(f);
    }
    return out;
  };
  for (let i = 0; i + 2 < stmt.length; i++) {
    const q = stmt[i], d = stmt[i + 1], c = stmt[i + 2];
    if (!isName(q) || !sep(d, sys) || !isName(c) || d.from !== q.to || c.from !== d.to) continue;
    if (sep(stmt[i - 1], sys) || sep(stmt[i + 3], sys) || stmt[i + 3]?.text === "(") continue;
    const fs = byQual({ name: unquote(q.text), quoted: q.k === "quoted" });
    if (!fs) continue;
    const col = norm(env.driver, { name: unquote(c.text), quoted: c.k === "quoted" });
    if (!fs.some((f) => find(f.cols!, col)) && await verify(env, m, fs) && !fs.some((f) => find(f.cols!, col))) {
      const names = [...new Set(fs.map((f) => f.table))].join(", ");
      out.push({ from: c.from, to: c.to, severity: "error", message: fmt(t.lintNoColumn, unquote(c.text), names) });
    }
  }

  // coluna sem prefixo: só em SELECT/UPDATE/DELETE com todas as tabelas encontradas
  if (!["select", "update", "delete"].includes(first) || ctes.size) return;
  const tabs: Found[] = [];
  for (const r of refs) {
    const f = found.get(r);
    if (r.subquery || !f || f === "missing" || !f.cols) return;
    tabs.push(f);
  }
  let all = tabs.flatMap((f) => f.cols!);
  // alias de coluna definidos na instrução (AS x, ou `expr x`)
  const aliases = new Set<string>();
  // (BT5) nomes de coluna declarados: `AS j(k, v)`, `) j(k, v)`, JSON_TABLE `COLUMNS (...)`,
  // OPENJSON `WITH (...)` e janelas `w AS (...)`
  const declared = (open: number) => {
    for (let k = open + 1, depth = 1; k < stmt.length && depth > 0; k++) {
      const x = stmt[k];
      if (x.text === "(") depth++;
      else if (x.text === ")") depth--;
      else if (depth === 1 && isName(x) && (stmt[k - 1].text === "(" || stmt[k - 1].text === ",")) aliases.add(unquote(x.text).toLowerCase());
    }
  };
  for (let i = 0; i + 1 < stmt.length; i++) {
    const x = stmt[i], n = stmt[i + 1], p = stmt[i - 1];
    if (x.k === "word" && n.text === "(" && ["columns", "with"].includes(lower(x))) declared(i + 1);
    else if (isName(x) && n.text === "(" && p && ((p.k === "word" && lower(p) === "as") || p.text === ")") && !words.has(lower(x))) declared(i + 1);
    else if (isName(x) && n.k === "word" && lower(n) === "as" && stmt[i + 2]?.text === "(") aliases.add(unquote(x.text).toLowerCase());
  }
  const isColName = (i: number): boolean => {
    const x = stmt[i];
    if (!isName(x) || x.k !== "word" || x.text.startsWith("@")) return false;
    const w = lower(x), p = stmt[i - 1], n = stmt[i + 1];
    if (words.has(w) || EXTRA.has(w) || refNames.has(w)) return false;
    // (BT5) prefixo de literal: N'..', E'..', B'..', X'..', _utf8mb4'..', U&'..'
    if (n && ((n.k === "string" && (n.from === x.to || w.startsWith("_"))) || (n.text === "&" && n.from === x.to && w === "u"))) return false;
    // (BT5) collation, charset do CONVERT(.. USING x), nome de janela, índice do INDEXED BY
    if (p?.k === "word" && (NAME_AFTER.has(lower(p)) || (lower(p) === "by" && stmt[i - 2] && lower(stmt[i - 2]) === "indexed"))) return false;
    // (BT5) unidade de data no 1º argumento: DATEADD(dd, ..), EXTRACT(dow FROM ..)
    if (p?.text === "(" && stmt[i - 2]?.k === "word" && DATE_FNS.has(lower(stmt[i - 2])) && (n?.text === "," || (n?.k === "word" && lower(n) === "from"))) return false;
    if (SYS_COLS.has(w)) return false;
    if (p && (sep(p, sys) || p.text === ":" || (p.k === "word" && lower(p) === "as"))) { if (p.k === "word") aliases.add(w); return false; }
    if (n && (sep(n, sys) || n.text === "(")) return false;
    // logo depois de um valor/nome/")" sem vírgula: é alias implícito
    if (p && (p.k === "num" || p.k === "string" || p.k === "quoted" || p.text === ")" || (p.k === "word" && !words.has(lower(p)) && !EXTRA.has(lower(p))))) { aliases.add(w); return false; }
    return true;
  };
  const cand: Tok[] = [];
  for (let i = 0; i < stmt.length; i++) if (isColName(i)) cand.push(stmt[i]);
  const missing = (x: Tok) => !aliases.has(x.text.toLowerCase()) && !find(all, norm(env.driver, { name: x.text, quoted: false }));
  if (cand.some(missing)) {
    // confirma no banco antes de acusar (cache do disco pode estar velho)
    if (!await verify(env, m, tabs)) return;
    all = tabs.flatMap((f) => f.cols!);
  }
  for (const x of cand) {
    if (missing(x)) {
      out.push({ from: x.from, to: x.to, severity: "warning", message: fmt(t.lintNoColumnAny, x.text) });
    }
  }
}

/** Extensão do editor SQL. `getEnv` = conexão atual (a mesma do autocompletar). */
export function sqlCheck(getEnv: () => CompletionEnv) {
  return [linter(async (view: EditorView) => {
    const env = getEnv();
    const doc = view.state.doc.toString();
    const lexOpt = { hashComments: env.driver === "mysql" || env.driver === "mariadb", systemNaming: env.systemNaming };
    const stmts = await splitStatements(doc, tokenize(doc, lexOpt), env);
    const out: Diagnostic[] = [];
    for (const s of stmts) syntax(s, out);
    if (env.connId && env.connected) {
      try {
        const m = await ensureMeta(env, doc);
        const words = dialectWords(env);
        const budget = { n: MAX_FETCH };
        // a instrução do cursor primeiro: as colunas dela são as primeiras a vir do banco
        const head = view.state.selection.main.head;
        const dist = (s: Tok[]) => (head < s[0].from ? s[0].from - head : head > s[s.length - 1].to ? head - s[s.length - 1].to : 0);
        for (const s of [...stmts].sort((a, b) => dist(a) - dist(b))) {
          try { await semantic(env, m, s, words, budget, out); } catch { /* metadados indisponíveis: ignora a instrução */ }
        }
        // faltou buscar tabelas (limite por passada): verifica de novo com o cache maior
        if (budget.n < 0) setTimeout(() => recheck(view), 300);
      } catch { /* sem metadados: só a sintaxe */ }
    }
    // o texto pode ter mudado enquanto buscava no banco
    const len = view.state.doc.length;
    return out.filter((d) => d.to <= len);
  }, { delay: 700, needsRefresh: (u) => u.transactions.some((tr) => tr.effects.some((e) => e.is(refresh))) }),
  ranPlugin(getEnv)];
}

/** Prazo do backend para repetir um `fresh` (FRESH_TTL em completion.rs) + folga. */
const AFTER_RUN_MS = 2300;

/**
 * Depois de executar SQL na conexão do editor (evento `rustql:sql-ran`, detail = connId),
 * um CREATE/ALTER/DROP pode ter mudado o catálogo: as marcas "não existe" voltam a ser
 * confirmadas no banco, sem esperar o usuário mexer no texto.
 */
function ranPlugin(getEnv: () => CompletionEnv) {
  return ViewPlugin.fromClass(class {
    timer: ReturnType<typeof setTimeout> | undefined;
    onRan: (e: Event) => void;
    constructor(readonly view: EditorView) {
      this.onRan = (e: Event) => {
        const id = (e as CustomEvent<string>).detail;
        if (!id || getEnv().connId !== id) return;
        markStale(id);
        clearTimeout(this.timer);
        this.timer = setTimeout(() => recheck(this.view), AFTER_RUN_MS);
      };
      window.addEventListener("rustql:sql-ran", this.onRan);
    }
    destroy() {
      clearTimeout(this.timer);
      window.removeEventListener("rustql:sql-ran", this.onRan);
    }
  });
}

// pede uma nova verificação sem o texto mudar
const refresh = StateEffect.define<null>();

/** Refaz a verificação (ex.: conectou ou trocou de conexão). */
export const recheck = (v: EditorView | null | undefined) => {
  if (!v || !v.dom.isConnected) return;
  v.dispatch({ effects: refresh.of(null) });
  forceLinting(v);
};
