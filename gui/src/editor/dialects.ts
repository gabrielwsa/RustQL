// Dialetos do CodeMirror por driver; o Db2 for i não existe no lang-sql,
// então é definido aqui a partir do SQL padrão com as palavras do Db2.
import { MariaSQL, MSSQL, MySQL, PostgreSQL, SQLDialect, SQLite, StandardSQL } from "@codemirror/lang-sql";
import type { DriverKind } from "../api";

const DB2_KEYWORDS = `fetch first next row rows only offset limit values with nc ur cs rs rr chg all none
  optimize for read only isolation level commit rollback savepoint merge using matched when then else end
  rrn concat label comment alias lateral listagg within group over partition by order rank dense_rank row_number
  sequence nextval prevval next value previous value identity generated always default call declare global temporary
  table session replace current server schema path sqlid user session_user system_user days months years hours
  minutes seconds microseconds escape exists between distinct union except intersect returning final new old
  data initially deleted including excluding defaults preserve rows on commit not logged qtemp with data no
  truncate immediate reuse storage ignore delete triggers restart identity begin atomic signal set sqlstate
  rcdfmt system name for column`;

const DB2_TYPES = `char character varchar graphic vargraphic dbclob clob blob binary varbinary decimal dec numeric
  integer int smallint bigint real double float decfloat date time timestamp rowid xml boolean datalink`;

const DB2_BUILTIN = `coalesce ifnull nullif value cast digits char varchar substr substring locate locate_in_string
  position trim strip ltrim rtrim upper lower ucase lcase length character_length octet_length left right lpad rpad
  replace translate posstr hex round truncate trunc mod abs ceiling floor sign power sqrt year month day hour minute
  second microsecond dayofweek dayofyear week quarter days julian_day varchar_format timestamp_format to_char to_date
  date time timestamp now count sum avg min max stddev variance listagg row_number rank dense_rank lag lead
  regexp_like regexp_substr regexp_replace json_object json_array json_value json_table xmlserialize`;

const join = (...s: string[]) => s.join(" ").split(/\s+/).filter(Boolean).join(" ");

// palavras do SQL padrão do lang-sql (o `spec` dele vem vazio: a lista fica em dialect.words)
const std = (() => {
  const w = (StandardSQL as unknown as { dialect: { words: Record<string, number> } }).dialect.words;
  const kw = w.select, ty = w.integer;
  const of = (t: number) => Object.keys(w).filter((k) => w[k] === t).join(" ");
  return { keywords: of(kw), types: of(ty) };
})();

export const Db2i = SQLDialect.define({
  keywords: join(std.keywords, DB2_KEYWORDS),
  types: join(std.types, DB2_TYPES),
  builtin: DB2_BUILTIN,
  identifierQuotes: '"',
});

export function cmDialect(d: DriverKind | null): SQLDialect {
  switch (d) {
    case "postgres": return PostgreSQL;
    case "mysql": return MySQL;
    case "mariadb": return MariaSQL;
    case "sqlite": return SQLite;
    case "mssql": return MSSQL;
    case "db2i": case "db2": return Db2i;
    default: return StandardSQL;
  }
}

/** Como o banco guarda nomes não citados: Db2 maiúsculo, PG minúsculo. */
export function foldCase(d: DriverKind | null): "upper" | "lower" | "keep" {
  if (d === "db2i" || d === "db2" || d === "oracle") return "upper";
  if (d === "postgres") return "lower";
  return "keep";
}

/** Cita o nome quando necessário para ser usado no editor. */
export function quoteIdent(d: DriverKind | null, name: string): string {
  if (d === "mysql" || d === "mariadb") return /^[A-Za-z_][A-Za-z0-9_$]*$/.test(name) ? name : "`" + name.replace(/`/g, "``") + "`";
  const fc = foldCase(d);
  const plain = fc === "upper" ? /^[A-Z_#@$][A-Z0-9_#@$]*$/ : fc === "lower" ? /^[a-z_][a-z0-9_$]*$/ : /^[A-Za-z_][A-Za-z0-9_$]*$/;
  return plain.test(name) ? name : '"' + name.replace(/"/g, '""') + '"';
}
