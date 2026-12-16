// Erros do banco em uma frase curta na frente do texto original (que continua
// inteiro para copiar). Códigos do Db2 for i (SQLnnnn/SQLCODE), SQLSTATE do PG,
// números do MySQL e textos do SQLite.
import { t } from "./i18n";

const RULES: [RegExp, (msg: string) => string][] = [
  // MySQL 1267/1270/1271: collations diferentes; sugere o COLLATE com as do próprio erro (BT1)
  [/\b127[01]\b|\b1267\b|Illegal mix of collations/i, (msg) => {
    const c = [...new Set([...msg.matchAll(/\(([a-z0-9_]+),[A-Z]+\)/g)].map((m) => m[1]))];
    return t.errCollation.replace("{0}", c.join(t.errCollationOr) || "utf8mb4_general_ci");
  }],
  [/SQL0?798\b|SQLCODE -798\b|428C9|cannot insert a non-DEFAULT value into column|cannot insert into column .* generated always|value .* generated column|3105\b/i, () => t.errGenerated],
  [/SQL0?803\b|SQLCODE -803\b|\b23505\b|\b1062\b|duplicate key|UNIQUE constraint failed/i, () => t.errDuplicate],
  [/SQL0?530\b|SQLCODE -530\b|\b1452\b|is not present in table|FOREIGN KEY constraint failed/i, () => t.errFkMissing],
  [/SQL0?532\b|SQLCODE -532\b|\b1451\b|is still referenced from table/i, () => t.errFkUsed],
  [/SQL7008\b|SQLCODE -7008\b/i, () => t.errNoJournal],
  [/SQL0?407\b|SQLCODE -407\b|\b23502\b|\b1048\b|NOT NULL constraint failed|violates not-null constraint/i, () => t.errNotNull],
  [/SQL0?(302|404)\b|SQLCODE -(302|404)\b|\b22001\b|\b1406\b|value too long/i, () => t.errTooLong],
  [/SQL0?913\b|SQLCODE -913\b|\b55P03\b|\b1205\b|lock timeout|database is locked/i, () => t.errLocked],
  [/SQL0?551\b|SQLCODE -551\b|\b42501\b|\b1142\b|permission denied|not authorized/i, () => t.errDenied],
  [/SQL0?206\b|SQLCODE -206\b|\b42703\b|\b1054\b|no such column|column .* does not exist|unknown column/i, () => t.errNoColumn],
  [/SQL0?204\b|SQLCODE -204\b|\b42P01\b|\b1146\b|no such table|relation .* does not exist|doesn't exist/i, () => t.errNoTable],
  [/SQL0?(180|181)\b|SQLCODE -(180|181)\b|\b2200[78]\b|invalid input syntax for type (date|time)/i, () => t.errDate],
  [/SQL0?420\b|SQLCODE -420\b|\b22018\b|\b22P02\b|invalid input syntax/i, () => t.errConvert],
  [/SQL0?104\b|SQLCODE -104\b|\b42601\b|\b1064\b|syntax error/i, () => t.errSyntax],
];

/** "Frase curta - texto original"; sem regra conhecida, o texto como veio. */
export function friendlyError(msg: string): string {
  const hit = RULES.find(([re]) => re.test(msg));
  return hit ? `${hit[1](msg)} - ${msg}` : msg;
}

/** `UNREACHABLE|host:porta|detalhe` em texto legível; diz quando quem falhou foi o túnel SSH */
export function unreachableText(msg: string, c?: { host: string; ssh?: { host: string } | null } | null): string {
  const [, target = "", ...rest] = msg.split("|");
  const detail = rest.join("|").trim();
  // com túnel, o banco é alcançado por dentro dele: alvo diferente do host do banco = servidor SSH
  const ssh = !!c?.ssh && !target.startsWith(`${c.host}:`);
  return `${ssh ? t.sshUnreachable : t.dbUnreachable} ${target}${detail ? ` (${detail})` : ""}`;
}
