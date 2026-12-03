// Onde está o erro no SQL: o nome citado na mensagem do banco (coluna/tabela/token)
// procurado dentro da instrução que falhou.

const STOP = new Set(["SQLSTATE", "SQLCODE", "SQL", "FILE", "LIB", "TYPE", "NULL", "ERROR", "DB2", "IBM"]);

const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** posição [from, to) dentro de `stmt` do nome citado em `msg`; null se não achar */
export function errorSpan(msg: string, stmt: string): { from: number; to: number } | null {
  const cands: string[] = [];
  // nomes entre aspas ("col", 'tab', `x`)
  for (const m of msg.matchAll(/["'`]([^"'`\n]{1,128})["'`]/g)) cands.push(m[1]);
  // SQLite: "no such column: x", "near \"x\""
  for (const m of msg.matchAll(/no such (?:column|table|function): ([\w.$#@]+)/gi)) cands.push(m[1]);
  // Db2 for i: nomes em maiúsculas no texto (depois do [SQLnnnn])
  const body = msg.replace(/\[SQL\d+\]|\(SQLSTATE[^)]*\)/g, " ");
  for (const m of body.matchAll(/\b[A-Z_#@$][A-Z0-9_#@$]*(?:\.[A-Z_#@$][A-Z0-9_#@$]*)?\b/g)) {
    if (m[0].length >= 2 && !STOP.has(m[0])) cands.push(m[0]);
  }
  for (const c of cands) {
    const name = c.split(/[./]/).pop()!.trim();
    if (!name) continue;
    const re = new RegExp(`(^|[^\\w$#@])(${esc(name)})(?![\\w$#@])`, "i");
    const m = re.exec(stmt);
    if (m) {
      const from = m.index + m[1].length;
      return { from, to: from + m[2].length };
    }
  }
  return null;
}

/** posição da instrução no texto: a ocorrência mais perto do cursor */
export function stmtOffset(doc: string, stmt: string, near: number): number | null {
  const s = stmt.trim();
  if (!s) return null;
  let best: number | null = null;
  for (let i = doc.indexOf(s); i >= 0; i = doc.indexOf(s, i + 1)) {
    if (best == null || Math.abs(i - near) < Math.abs(best - near)) best = i;
  }
  return best;
}
