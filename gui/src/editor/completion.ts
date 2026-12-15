// Autocompletar com metadados: tabelas/views e schemas vêm do backend (cache por
// conexão); colunas só quando o usuário digita `tabela.` ou `alias.`.
import type { Completion, CompletionContext, CompletionResult, CompletionSource } from "@codemirror/autocomplete";
import type { DriverKind } from "../api";
import { editorApi, type MetaName } from "./api";
import { foldCase, quoteIdent } from "./dialects";
import { t } from "../i18n";
import { cursorContext, type NamePart, qualifiers, statementTokens, tableRefs, tokenize, type TableRef } from "./sqlparse";
import { entityApi, type Entity } from "../entity/api";

export interface CompletionEnv {
  connId: string | null;
  driver: DriverKind | null;
  connected: boolean;
  /** Db2 for i com naming=system: LIB/ARQUIVO */
  systemNaming: boolean;
}

export interface Meta {
  schemas: string[];
  defaults: string[];
  tables: Map<string, MetaName[]>;
  columns: Map<string, MetaName[]>;
  /** pedido de schemas em andamento */
  loading: Promise<void> | null;
  /** hora (ms) da última confirmação no banco de cada schema/tabela: o cache pode ter vindo
   *  do disco ou estar velho por um CREATE/ALTER feito depois (ver `needsVerify`) */
  verified: Map<string, number>;
}

/** Reconfirma no banco no máximo a cada 5 s por chave (o backend ainda limita a 1 busca a cada 2 s). */
const VERIFY_MS = 5000;
export function needsVerify(m: Meta, key: string): boolean {
  const at = m.verified.get(key);
  return at === undefined || Date.now() - at >= VERIFY_MS;
}

const metas = new Map<string, Meta>();

/** Esquece o cache da conexão; o próximo pedido recarrega do banco. */
/** Depois de executar SQL: o que foi confirmado volta a ser confirmado no próximo check. */
export function markStale(connId: string): void {
  metas.get(connId)?.verified.clear();
}

/** Esquece o cache em memória da conexão (conexão excluída ou com host/banco alterado). */
export function forgetMeta(connId: string): void {
  metas.delete(connId);
}

export async function refreshMeta(connId: string): Promise<void> {
  metas.delete(connId);
  const m = newMeta();
  metas.set(connId, m);
  await load(connId, m, [], true);
}

function newMeta(): Meta {
  return { schemas: [], defaults: [], tables: new Map(), columns: new Map(), loading: null, verified: new Map() };
}

export async function load(connId: string, m: Meta, schemas: string[], refresh = false, fresh: string[] = []): Promise<void> {
  while (m.loading) await m.loading;
  const p = editorApi.completionNames(connId, schemas, refresh, fresh).then((r) => {
    m.schemas = r.schemas;
    m.defaults = r.defaults;
    for (const [s, t] of Object.entries(r.tables)) m.tables.set(s, t);
  });
  m.loading = p.finally(() => { m.loading = null; });
  await m.loading;
}

/** Nome como o banco guarda: sem aspas segue a caixa do banco. */
export function norm(d: DriverKind | null, p: NamePart): string {
  if (p.quoted) return p.name;
  const f = foldCase(d);
  return f === "upper" ? p.name.toUpperCase() : f === "lower" ? p.name.toLowerCase() : p.name;
}

/** Procura na lista: exato, senão sem caixa. */
export function find(list: string[], name: string): string | undefined {
  return list.find((x) => x === name) ?? list.find((x) => x.toLowerCase() === name.toLowerCase());
}

export async function ensureMeta(env: CompletionEnv, doc: string): Promise<Meta> {
  const id = env.connId!;
  let m = metas.get(id);
  if (!m) {
    m = newMeta();
    metas.set(id, m);
    try { await load(id, m, []); } catch (e) { metas.delete(id); throw e; }
  }
  // schemas/bibliotecas citados no texto ainda não carregados
  const cited = qualifiers(tokenize(doc), env.systemNaming)
    .map((q) => find(m!.schemas, q))
    .filter((s): s is string => !!s && !m!.tables.has(s));
  if (cited.length) await load(id, m, [...new Set(cited)]);
  return m;
}

/** Tabela real (schema, nome) a partir das partes do nome no SQL. */
async function resolveTable(env: CompletionEnv, m: Meta, parts: NamePart[]): Promise<{ schema: string; table: string } | null> {
  if (parts.length === 0) return null;
  const tname = norm(env.driver, parts[parts.length - 1]);
  const pick = (schema: string) => {
    const t = m.tables.get(schema);
    const hit = t && find(t.map((x) => x.name), tname);
    return hit ? { schema, table: hit } : null;
  };
  if (parts.length >= 2) {
    const s = find(m.schemas, norm(env.driver, parts[parts.length - 2]));
    if (!s) return null;
    if (!m.tables.has(s)) await load(env.connId!, m, [s]);
    return pick(s) ?? { schema: s, table: tname };
  }
  for (const s of m.defaults) {
    const hit = pick(s);
    if (hit) return hit;
  }
  return null;
}

export async function columns(env: CompletionEnv, m: Meta, schema: string, table: string, fresh = false): Promise<MetaName[]> {
  const key = schema + "\u0000" + table;
  let c = fresh ? undefined : m.columns.get(key);
  if (!c) {
    c = await editorApi.completionColumns(env.connId!, schema, table, fresh);
    m.columns.set(key, c);
  }
  return c;
}

// JOIN ... ON: condição pronta pelas chaves estrangeiras entre a tabela do JOIN e as anteriores
const entities = new Map<string, Promise<Entity | null>>();
function entityOf(env: CompletionEnv, schema: string, table: string): Promise<Entity | null> {
  const key = `${env.connId}\u0000${schema}\u0000${table}`;
  let p = entities.get(key);
  if (!p) {
    const path = env.driver === "sqlite" ? ["tables", table] : [schema, "tables", table];
    p = entityApi.get(env.connId!, path).catch(() => null);
    entities.set(key, p);
  }
  return p;
}
const JOIN_ON = /\bjoin\s+((?:[\w$#@"`[\]]+[./])*[\w$#@"`[\]]+)(?:\s+(?:as\s+)?([\w$#@]+))?\s+on\s+[\w$#@]*$/i;

async function joinConditions(env: CompletionEnv, m: Meta, before: string, refs: TableRef[]): Promise<Completion[]> {
  const j = JOIN_ON.exec(before);
  if (!j) return [];
  const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
  const strip = (s: string) => s.replace(/^["`[]|["`\]]$/g, "");
  const jParts = j[1].split(/[./]/).map(strip);
  const jAlias = j[2] && !/^on$/i.test(j[2]) ? j[2] : null;
  const jRef = refs.find((r) => r.alias && jAlias ? same(r.alias.name, jAlias) : same(r.parts[r.parts.length - 1]?.name ?? "", jParts[jParts.length - 1]));
  if (!jRef) return [];
  const jt = await resolveTable(env, m, jRef.parts);
  if (!jt) return [];
  const je = await entityOf(env, jt.schema, jt.table);
  if (!je) return [];
  const q = (n: string) => quoteIdent(env.driver, n);
  const nameOf = (r: TableRef) => r.alias?.name ?? r.parts.map((p) => p.name).join(".");
  const jn = nameOf(jRef);
  const out: Completion[] = [];
  for (const r of refs) {
    if (r === jRef || r.subquery) continue;
    const rt = await resolveTable(env, m, r.parts);
    if (!rt) continue;
    const rn = nameOf(r);
    // JOIN -> anterior (FK da tabela do JOIN) e anterior -> JOIN (FK que aponta para ela)
    for (const fk of je.foreign_keys) if (same(fk.ref_table, rt.table)) {
      out.push({ label: fk.columns.map((c, i) => `${jn}.${q(c)} = ${rn}.${q(fk.ref_columns[i] ?? c)}`).join(" AND "), type: "keyword", detail: `FK ${fk.name}`, boost: 20 });
    }
    for (const fk of je.references) if (same(fk.table, rt.table)) {
      out.push({ label: fk.columns.map((c, i) => `${jn}.${q(fk.ref_columns[i] ?? c)} = ${rn}.${q(c)}`).join(" AND "), type: "keyword", detail: `FK ${fk.name}`, boost: 20 });
    }
  }
  return out;
}

const KIND_LABEL: Record<string, string> = { table: t.edKindTable, view: t.edKindView, column: "" };

function opt(env: CompletionEnv, n: MetaName, boost = 0): Completion {
  return {
    label: quoteIdent(env.driver, n.name),
    type: n.kind === "column" ? "property" : "type",
    detail: n.kind === "column" ? (n.detail ?? "") : KIND_LABEL[n.kind],
    boost,
  };
}

/**
 * Filtra e ordena as sugestões aqui (filter: false): o CodeMirror ordena por "nota" e põe
 * nomes curtos antes, o que embaralha as colunas. Aqui: começa com o digitado, depois contém;
 * em cada grupo, maior `boost` antes e, no empate, a ordem recebida (= ordem das colunas na tabela).
 */
export function inOrder(from: number, typed: string, options: Completion[]): CompletionResult | null {
  const q = typed.replace(/^["`[]/, "").toLowerCase();
  const plain = (o: Completion) => o.label.replace(/^["`[]/, "").toLowerCase();
  const hits = options
    .map((o, i) => {
      const at = q ? plain(o).indexOf(q) : 0;
      return { o, i, g: at === 0 ? 0 : at > 0 ? 1 : -1 };
    })
    .filter((h) => h.g >= 0)
    .sort((a, b) => a.g - b.g || (b.o.boost ?? 0) - (a.o.boost ?? 0) || a.i - b.i);
  if (!hits.length) return null;
  return {
    from,
    options: hits.map((h) => h.o),
    filter: false,
    // destaque do trecho digitado
    getMatch: (o) => {
      if (!q) return [];
      const off = /^["`[]/.test(o.label) ? 1 : 0;
      const at = o.label.toLowerCase().indexOf(q, off);
      return at < 0 ? [] : [at, at + q.length];
    },
  };
}

export function metaCompletion(getEnv: () => CompletionEnv): CompletionSource {
  return async (cx: CompletionContext): Promise<CompletionResult | null> => {
    const env = getEnv();
    if (!env.connId || !env.connected) return null;
    const doc = cx.state.doc.toString();
    const lexOpt = { hashComments: env.driver === "mysql" || env.driver === "mariadb", systemNaming: env.systemNaming };
    const c = cursorContext(doc, cx.pos, lexOpt);
    if (c.inert) return null;
    // depois de "JOIN t ON " já sugere a condição pela FK
    if (c.parts.length === 0 && c.typed === "" && !cx.explicit && !JOIN_ON.test(doc.slice(Math.max(0, cx.pos - 4000), cx.pos))) return null;

    let m: Meta;
    try { m = await ensureMeta(env, doc); } catch { return null; }
    if (cx.aborted) return null;

    const stmt = statementTokens(tokenize(doc, lexOpt), cx.pos);
    const refs = tableRefs(stmt, env.systemNaming);
    const options: Completion[] = [];

    try {
      if (c.parts.length === 0) {
        options.push(...await joinConditions(env, m, doc.slice(Math.max(0, cx.pos - 4000), cx.pos), refs));
        for (const s of m.defaults) for (const t of m.tables.get(s) ?? []) options.push(opt(env, t, 1));
        for (const s of m.schemas) options.push({ label: quoteIdent(env.driver, s), type: "namespace", detail: "schema" });
        for (const r of refs) if (r.alias) options.push({ label: r.alias.name, type: "variable", detail: "alias", boost: 3 });
        // colunas das tabelas da instrução (até 6 tabelas)
        for (const r of refs.filter((r) => !r.subquery).slice(0, 6)) {
          const t = await resolveTable(env, m, r.parts);
          if (t) for (const col of await columns(env, m, t.schema, t.table)) options.push(opt(env, col, 2));
        }
      } else if (c.parts.length === 1) {
        const q = c.parts[0];
        const alias = refs.find((r) => r.alias && (r.alias.quoted || q.quoted ? r.alias.name === q.name : r.alias.name.toLowerCase() === q.name.toLowerCase()));
        const target = alias ? (alias.subquery ? null : alias.parts) : [q];
        const t = target ? await resolveTable(env, m, target) : null;
        if (t) for (const col of await columns(env, m, t.schema, t.table)) options.push(opt(env, col));
        if (!alias) {
          const s = find(m.schemas, norm(env.driver, q));
          if (s) {
            if (!m.tables.has(s)) await load(env.connId, m, [s]);
            for (const tb of m.tables.get(s) ?? []) options.push(opt(env, tb));
          }
        }
      } else {
        const t = await resolveTable(env, m, c.parts.slice(-2));
        if (t) for (const col of await columns(env, m, t.schema, t.table)) options.push(opt(env, col));
      }
    } catch {
      // sessão ocupada ou erro de metadados: completa só com o que já havia
    }
    if (cx.aborted || options.length === 0) return null;
    // sem duplicados (mesmo nome em mais de uma origem)
    const seen = new Set<string>();
    const uniq = options.filter((o) => { const k = o.label + "\u0000" + o.type; if (seen.has(k)) return false; seen.add(k); return true; });
    return inOrder(c.from, doc.slice(c.from, cx.pos), uniq);
  };
}
