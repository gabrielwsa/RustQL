// Campos WHERE / ORDER BY da aba de dados: só um pedaço de SQL, nunca uma instrução extra
// (`1=1; drop table x`). Varre fora de strings, identificadores entre aspas e comentários.

export function isSingleFragment(s: string, driver: string): boolean {
  const my = driver === "mysql" || driver === "mariadb";
  const nests = driver === "postgres" || driver === "mssql";
  let i = 0;
  const n = s.length;
  while (i < n) {
    const c = s[i], d = s[i + 1];
    if (c === ";") return false;
    if (c === "'" || c === "\"" || (c === "`" && my)) {
      const q = c;
      i++;
      let closed = false;
      while (i < n) {
        if (my && s[i] === "\\" && q !== "`") { i += 2; continue; }
        if (s[i] === q) {
          if (s[i + 1] === q) { i += 2; continue; }
          closed = true;
          break;
        }
        i++;
      }
      if (!closed) return false;
      i++;
      continue;
    }
    if (c === "[" && driver === "mssql") {
      const e = s.indexOf("]", i + 1);
      if (e < 0) return false;
      i = e + 1;
      continue;
    }
    if (c === "$" && driver === "postgres") {
      const m = /^\$([A-Za-z_][A-Za-z0-9_]*)?\$/.exec(s.slice(i));
      if (m) {
        const e = s.indexOf(m[0], i + m[0].length);
        if (e < 0) return false;
        i = e + m[0].length;
        continue;
      }
    }
    if ((c === "-" && d === "-") || (c === "#" && my)) {
      const e = s.indexOf("\n", i);
      if (e < 0) return true;
      i = e + 1;
      continue;
    }
    if (c === "/" && d === "*") {
      let depth = 1;
      i += 2;
      while (i < n && depth > 0) {
        if (s[i] === "*" && s[i + 1] === "/") { depth--; i += 2; continue; }
        if (nests && s[i] === "/" && s[i + 1] === "*") { depth++; i += 2; continue; }
        i++;
      }
      if (depth > 0) return false;
      continue;
    }
    // SQL Server: separador de lote GO sozinho na linha
    if (driver === "mssql" && /^go\b/i.test(s.slice(i)) && (i === 0 || /\n\s*$/.test(s.slice(0, i)))) return false;
    i++;
  }
  return true;
}
