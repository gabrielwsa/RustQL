// Autocompletar com metadados: tabelas/views e schemas vêm do backend (cache por
// conexão); colunas só quando o usuário digita `tabela.` ou `alias.`.
import type { Completion, CompletionContext, CompletionResult, CompletionSource } from "@codemirror/autocomplete";
import type { DriverKind } from "../api";
import { editorApi, type MetaName } from "./api";
import { foldCase, quoteIdent } from "./dialects";
import { t } from "../i18n";
import { cursorContext, type NamePart, qualifiers, statementTokens, tableRefs, tokenize } from "./sqlparse";

export interface CompletionEnv {
  connId: string | null;
  driver: DriverKind | null;
  connected: boolean;
  /** Db2 for i com naming=system: LIB/ARQUIVO */
  systemNaming: boolean;
}

interface Meta {
  schemas: string[];
  defaults: string[];
  tables: Map<string, MetaName[]>;
  columns: Map<string, MetaName[]>;
  /** pedido de schemas em andamento */
  loading: Promise<void> | null;
}

const metas = new Map<string, Meta>();

/** Esquece o cache da conexão; o próximo pedido recarrega do banco. */
export async function refreshMeta(connId: string): Promise<void> {
  metas.delete(connId);
  const m = newMeta();
  metas.set(connId, m);
  await load(connId, m, [], true);
}

function newMeta(): Meta {
  return { schemas: [], defaults: [], tables: new Map(), columns: new Map(), loading: null };
}

async function load(connId: string, m: Meta, schemas: string[], refresh = false): Promise<void> {
  while (m.loading) await m.loading;
  const p = editorApi.completionNames(connId, schemas, refresh).then((r) => {
    m.schemas = r.schemas;
    m.defaults = r.defaults;
    for (const [s, t] of Object.entries(r.tables)) m.tables.set(s, t);
  });
  m.loading = p.finally(() => { m.loading = null; });
  await m.loading;
}

/** Nome como o banco guarda: sem aspas segue a caixa do banco. */
function norm(d: DriverKind | null, p: NamePart): string {
  if (p.quoted) return p.name;
  const f = foldCase(d);
  return f === "upper" ? p.name.toUpperCase() : f === "lower" ? p.name.toLowerCase() : p.name;
}

/** Procura na lista: exato, senão sem caixa. */
function find(list: string[], name: string): string | undefined {
  return list.find((x) => x === name) ?? list.find((x) => x.toLowerCase() === name.toLowerCase());
}

async function ensureMeta(env: CompletionEnv, doc: string): Promise<Meta> {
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

async function columns(env: CompletionEnv, m: Meta, schema: string, table: string): Promise<MetaName[]> {
  const key = schema + "\u0000" + table;
  let c = m.columns.get(key);
  if (!c) {
    c = await editorApi.completionColumns(env.connId!, schema, table);
    m.columns.set(key, c);
  }
  return c;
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

export function metaCompletion(getEnv: () => CompletionEnv): CompletionSource {
  return async (cx: CompletionContext): Promise<CompletionResult | null> => {
    const env = getEnv();
    if (!env.connId || !env.connected) return null;
    const doc = cx.state.doc.toString();
    const lexOpt = { hashComments: env.driver === "mysql" || env.driver === "mariadb", systemNaming: env.systemNaming };
    const c = cursorContext(doc, cx.pos, lexOpt);
    if (c.inert) return null;
    if (c.parts.length === 0 && c.typed === "" && !cx.explicit) return null;

    let m: Meta;
    try { m = await ensureMeta(env, doc); } catch { return null; }
    if (cx.aborted) return null;

    const stmt = statementTokens(tokenize(doc, lexOpt), cx.pos);
    const refs = tableRefs(stmt, env.systemNaming);
    const options: Completion[] = [];

    try {
      if (c.parts.length === 0) {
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
    return { from: c.from, options: uniq, validFor: /^["`]?[\w#@$\u00C0-\uFFFF]*$/ };
  };
}
