// Formatar SQL (Ctrl+Shift+F) com o sql-formatter, conforme o banco da aba.
import { db2i, formatDialect, mariadb, mysql, postgresql, sql, sqlite, transactsql } from "sql-formatter";
import type { DriverKind } from "../api";
import { settings } from "../settings";

const DIALECTS = { postgres: postgresql, mysql, mariadb, sqlite, db2i, db2: db2i, mssql: transactsql } as const;

/**
 * Formata com palavras-chave em maiúsculas. `${var}` passa intacto.
 * Com naming=system (Db2 for i), LIB/ARQUIVO é protegido para não virar divisão.
 */
export function formatSql(text: string, driver: DriverKind | null, systemNaming = false): string {
  const dialect = (driver && driver in DIALECTS ? DIALECTS[driver as keyof typeof DIALECTS] : sql);
  const saved: string[] = [];
  let src = text;
  if (systemNaming) {
    // só fora de strings/comentários: troca LIB/ARQ por um marcador
    src = text.replace(/('(?:[^']|'')*'|"(?:[^"]|"")*"|--[^\n]*|\/\*[\s\S]*?\*\/)|\b([A-Za-z#@$][\w#@$]*\/[A-Za-z#@$][\w#@$]*)/g,
      (m, skip: string | undefined, name: string | undefined) => {
        if (skip || !name) return m;
        saved.push(name);
        return `DBVWSYS${saved.length - 1}X`;
      });
  }
  let out = formatDialect(src, {
    dialect,
    keywordCase: settings().keywordUpper ? "upper" : "lower",
    tabWidth: settings().indent,
    paramTypes: { custom: [{ regex: String.raw`\$\{[^}\s]+\}` }] },
  });
  if (saved.length) out = out.replace(/DBVWSYS(\d+)X/g, (_, i: string) => saved[Number(i)]);
  return out;
}
