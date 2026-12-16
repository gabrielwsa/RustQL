// Análise léxica leve de SQL para o editor: instrução sob o cursor, tabelas
// e aliases do FROM/JOIN, qualificador antes do cursor. Sem dependências,
// para poder ser testado direto no node.

export type TokKind = "word" | "quoted" | "string" | "comment" | "num" | "var" | "punct";
export interface Tok { k: TokKind; text: string; from: number; to: number }

export interface LexOptions {
  /** `#` no início da linha é comentário (MySQL/MariaDB) */
  hashComments?: boolean;
}

const isWordStart = (c: string) => /[A-Za-z_#@$\u00C0-\uFFFF]/.test(c);
const isWordChar = (c: string) => /[A-Za-z0-9_#@$\u00C0-\uFFFF]/.test(c);

function skipQuoted(s: string, i: number, q: string): number {
  let j = i + 1;
  while (j < s.length) {
    if (s[j] === "\\" && q !== '"') j += 2;
    else if (s[j] === q) {
      if (s[j + 1] === q) j += 2;
      else return j + 1;
    } else j++;
  }
  return s.length;
}

function lineStart(s: string, i: number): boolean {
  for (let j = i - 1; j >= 0 && s[j] !== "\n"; j--) if (!/\s/.test(s[j])) return false;
  return true;
}

export function tokenize(s: string, opt: LexOptions = {}): Tok[] {
  const out: Tok[] = [];
  let i = 0;
  const push = (k: TokKind, from: number, to: number) => out.push({ k, text: s.slice(from, to), from, to });
  while (i < s.length) {
    const c = s[i];
    if (/\s/.test(c)) { i++; continue; }
    if (c === "-" && s[i + 1] === "-") {
      const e = s.indexOf("\n", i);
      const to = e < 0 ? s.length : e;
      push("comment", i, to); i = to; continue;
    }
    if (c === "/" && s[i + 1] === "*") {
      const e = s.indexOf("*/", i + 2);
      const to = e < 0 ? s.length : e + 2;
      push("comment", i, to); i = to; continue;
    }
    if (c === "#" && opt.hashComments && lineStart(s, i)) {
      const e = s.indexOf("\n", i);
      const to = e < 0 ? s.length : e;
      push("comment", i, to); i = to; continue;
    }
    if (c === "'") { const to = skipQuoted(s, i, c); push("string", i, to); i = to; continue; }
    // E'...' do PG: \' não fecha a string (BT6a)
    if ((c === "E" || c === "e") && s[i + 1] === "'" && !(i > 0 && /[\w$]/.test(s[i - 1]))) {
      let j = i + 2;
      while (j < s.length) {
        if (s[j] === "\\") { j += 2; continue; }
        if (s[j] === "'") { if (s[j + 1] === "'") { j += 2; continue; } j++; break; }
        j++;
      }
      const to = Math.min(j, s.length);
      push("string", i, to); i = to; continue;
    }
    if (c === '"' || c === "`") { const to = skipQuoted(s, i, c); push("quoted", i, to); i = to; continue; }
    if (c === "$") {
      const v = /^\$\{([A-Za-z_\u00C0-\uFFFF][\w.\u00C0-\uFFFF]*)\}/.exec(s.slice(i, i + 200));
      if (v) { push("var", i, i + v[0].length); i += v[0].length; continue; }
      const prevWord = i > 0 && /[A-Za-z0-9_]/.test(s[i - 1]);
      const tag = prevWord ? null : /^\$([A-Za-z_][A-Za-z0-9_]*)?\$/.exec(s.slice(i, i + 100));
      if (tag) {
        const e = s.indexOf(tag[0], i + tag[0].length);
        const to = e < 0 ? s.length : e + tag[0].length;
        push("string", i, to); i = to; continue;
      }
    }
    if (/[0-9]/.test(c)) {
      let j = i + 1;
      while (j < s.length && /[0-9.eE]/.test(s[j])) j++;
      push("num", i, j); i = j; continue;
    }
    if (isWordStart(c)) {
      let j = i + 1;
      while (j < s.length && isWordChar(s[j])) j++;
      push("word", i, j); i = j; continue;
    }
    push("punct", i, i + 1); i++;
  }
  return out;
}

/** Tira as aspas de um identificador ("a""b" -> a"b). */
export function unquote(t: string): string {
  const q = t[0];
  if ((q === '"' || q === "`") && t.length >= 2 && t.endsWith(q)) return t.slice(1, -1).split(q + q).join(q);
  return t;
}

/** Tokens (sem comentários) da instrução que contém `pos`, separando por `;`. */
export function statementTokens(toks: Tok[], pos: number): Tok[] {
  let start = 0;
  for (let i = 0; i < toks.length; i++) {
    const t = toks[i];
    if (t.k === "punct" && t.text === ";") {
      if (pos <= t.from) return toks.slice(start, i).filter((x) => x.k !== "comment");
      start = i + 1;
    }
  }
  return toks.slice(start).filter((x) => x.k !== "comment");
}

export interface NamePart { name: string; quoted: boolean }
export interface TableRef { parts: NamePart[]; alias: NamePart | null; subquery: boolean }

// palavras que encerram uma referência de tabela (não podem ser alias)
const STOP = new Set(`where on join left right inner outer full cross natural group order having limit union
  set using fetch offset values select window for with lateral straight_join except intersect minus returning
  and or partition tablesample use ignore force into from as when then else end connect start qualify
  optimize skip wait isolation not`.split(/\s+/));
// palavras que abrem um contexto de nomes de tabela
const TABLE_KW = new Set(["from", "join", "update", "into", "straight_join"]);
// palavras que encerram a lista do FROM
const CLAUSE_END = new Set(["where", "group", "order", "having", "limit", "union", "set", "fetch", "offset",
  "window", "for", "except", "intersect", "minus", "returning", "values", "select", "qualify", "optimize", "on", "using"]);

const lower = (t: Tok) => t.text.toLowerCase();
const isIdent = (t: Tok | undefined) => !!t && (t.k === "word" || t.k === "quoted" || t.k === "var");
const part = (t: Tok): NamePart => ({ name: unquote(t.text), quoted: t.k === "quoted" });

/**
 * Tabelas citadas na instrução: `FROM a.b x, c AS y JOIN d z`, `UPDATE t a`,
 * `INSERT INTO lib/arq`. `systemNaming` aceita `/` entre biblioteca e arquivo (Db2 for i).
 */
export function tableRefs(toks: Tok[], systemNaming = false): TableRef[] {
  const refs: TableRef[] = [];
  // por nível de parênteses: estamos numa lista de FROM?
  const inFrom: boolean[] = [false];
  let i = 0;
  const sep = (t: Tok | undefined) => !!t && t.k === "punct" && (t.text === "." || (systemNaming && t.text === "/"));

  const parseRef = (kw: string): void => {
    let ref: TableRef;
    if (toks[i]?.k === "word" && lower(toks[i]) === "lateral") i++;
    if (toks[i]?.k === "punct" && toks[i].text === "(") {
      // subconsulta: o conteúdo é analisado no laço principal; aqui só o alias depois do ")"
      let d = 0, j = i;
      for (; j < toks.length; j++) {
        if (toks[j].text === "(" && toks[j].k === "punct") d++;
        else if (toks[j].text === ")" && toks[j].k === "punct" && --d === 0) break;
      }
      // analisa o que está dentro e volta para o alias
      refs.push(...tableRefs(toks.slice(i + 1, j), systemNaming));
      i = j + 1;
      ref = { parts: [], alias: null, subquery: true };
    } else {
      if (!isIdent(toks[i]) || (toks[i].k === "word" && STOP.has(lower(toks[i])))) return;
      const parts = [part(toks[i++])];
      while (sep(toks[i]) && isIdent(toks[i + 1])) { parts.push(part(toks[i + 1])); i += 2; }
      // função de tabela, TABLE(...) / UNNEST(...); em INSERT INTO t (cols) é a lista de colunas
      if (toks[i]?.text === "(" && toks[i].k === "punct") {
        if (kw === "into") refs.push({ parts, alias: null, subquery: false });
        return;
      }
      ref = { parts, alias: null, subquery: false };
    }
    if (toks[i]?.k === "word" && lower(toks[i]) === "as") i++;
    const a = toks[i];
    if (isIdent(a) && !(a.k === "word" && STOP.has(lower(a)))) { ref.alias = part(a); i++; }
    refs.push(ref);
  };

  while (i < toks.length) {
    const t = toks[i];
    if (t.k === "punct" && t.text === "(") { inFrom.push(false); i++; continue; }
    if (t.k === "punct" && t.text === ")") { if (inFrom.length > 1) inFrom.pop(); i++; continue; }
    const top = inFrom.length - 1;
    if (t.k === "word") {
      const w = lower(t);
      if (TABLE_KW.has(w)) {
        i++;
        // DELETE FROM / INSERT INTO / UPDATE: uma tabela; FROM e JOIN: lista
        inFrom[top] = w === "from" || w === "join";
        parseRef(w);
        continue;
      }
      if (CLAUSE_END.has(w)) inFrom[top] = false;
      i++;
      continue;
    }
    if (t.k === "punct" && t.text === "," && inFrom[top]) { i++; parseRef(","); continue; }
    i++;
  }
  return refs;
}

/** Nomes seguidos de `.` (ou `/`) no texto: candidatos a schema/biblioteca. */
export function qualifiers(toks: Tok[], systemNaming = false): string[] {
  const out = new Set<string>();
  for (let i = 0; i + 1 < toks.length; i++) {
    const t = toks[i], n = toks[i + 1];
    if ((t.k === "word" || t.k === "quoted") && n.k === "punct" && n.from === t.to
      && (n.text === "." || (systemNaming && n.text === "/"))
      && !(i > 0 && toks[i - 1].k === "punct" && toks[i - 1].text === "." && toks[i - 1].to === t.from)) {
      out.add(unquote(t.text));
    }
  }
  return [...out];
}

export interface CursorContext {
  /** identificadores antes do que está sendo digitado (a.b.| -> [a, b]) */
  parts: NamePart[];
  /** início do trecho digitado (para substituir na conclusão) */
  from: number;
  /** trecho digitado, sem aspas */
  typed: string;
  /** cursor em string/comentário: não completar */
  inert: boolean;
}

/** O que está antes do cursor: qualificador e palavra parcial. */
export function cursorContext(text: string, pos: number, opt: LexOptions & { systemNaming?: boolean } = {}): CursorContext {
  const toks = tokenize(text.slice(0, pos), opt);
  const last = toks[toks.length - 1];
  const ctx: CursorContext = { parts: [], from: pos, typed: "", inert: false };
  if (!last) return ctx;
  let k = toks.length - 1;
  if (last.to === pos) {
    const lineComment = last.k === "comment" && !last.text.startsWith("/*");
    const open = (last.k === "string" || last.k === "comment" || last.k === "quoted") && !closed(last.text);
    if (lineComment || (open && last.k !== "quoted")) { ctx.inert = true; return ctx; }
    // identificador entre aspas ainda aberto conta como digitação
    if (open) { ctx.from = last.from; ctx.typed = last.text.slice(1); k--; }
    else if (last.k === "word" || last.k === "quoted") { ctx.from = last.from; ctx.typed = unquote(last.text); k--; }
  }
  // [ident sep]* imediatamente antes
  while (k >= 1) {
    const s = toks[k], id = toks[k - 1];
    const isSep = s.k === "punct" && (s.text === "." || (opt.systemNaming && s.text === "/"));
    const touching = s.to === (k === toks.length - 1 ? pos : toks[k + 1].from) && id.to === s.from;
    if (!isSep || !touching || !(id.k === "word" || id.k === "quoted")) break;
    ctx.parts.unshift(part(id));
    k -= 2;
    if (ctx.parts.length >= 3) break;
  }
  return ctx;
}

/** E'...' do PG (com o prefixo) fechada: `\x` e `''` não fecham (BT6a) */
export function eClosed(q: string): boolean {
  for (let j = 2; j < q.length; j++) {
    if (q[j] === "\\") { j++; continue; }
    if (q[j] === "'") { if (q[j + 1] === "'") { j++; continue; } return j === q.length - 1; }
  }
  return false;
}

function closed(q: string): boolean {
  if (/^[Ee]'/.test(q)) return eClosed(q);
  if (q.startsWith("/*")) return q.length >= 4 && q.endsWith("*/");
  if (q.startsWith("$")) { const tag = /^\$[A-Za-z0-9_]*\$/.exec(q)?.[0] ?? "$$"; return q.length >= tag.length * 2 && q.endsWith(tag); }
  return q.length >= 2 && q.endsWith(q[0]) && skipQuoted(q, 0, q[0]) === q.length;
}
