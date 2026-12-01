// Templates (snippets) do editor: conjunto embutido por dialeto + os do usuário
// (templates.json na pasta de configuração). Campos: #{nome}; Tab avança.
import { snippetCompletion, type Completion, type CompletionSource } from "@codemirror/autocomplete";
import type { DriverKind } from "../api";
import { t } from "../i18n";
import { editorApi, type UserTemplate } from "./api";

export interface Template { name: string; abbr: string; body: string }

function builtins(d: DriverKind | null): Template[] {
  const tb = `#{${t.tplPhTable}}`;
  const cond = `#{${t.tplPhCond}}`;
  const id = d === "db2i" ? "ID INTEGER GENERATED ALWAYS AS IDENTITY PRIMARY KEY"
    : d === "postgres" ? "id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY"
    : d === "mysql" || d === "mariadb" ? "id bigint AUTO_INCREMENT PRIMARY KEY"
    : d === "sqlite" ? "id INTEGER PRIMARY KEY"
    : "id integer PRIMARY KEY";
  const list: Template[] = [
    { abbr: "sel", name: "SELECT", body: `SELECT #{*}\nFROM ${tb}\n#{}` },
    { abbr: "selc", name: "SELECT COUNT(*)", body: `SELECT COUNT(*)\nFROM ${tb}\n#{}` },
    { abbr: "ins", name: "INSERT", body: `INSERT INTO ${tb} (#{${t.tplPhCols}})\nVALUES (#{${t.tplPhVals}})` },
    { abbr: "upd", name: "UPDATE", body: `UPDATE ${tb}\nSET #{${t.tplPhCol}} = #{${t.tplPhVal}}\nWHERE ${cond}` },
    { abbr: "del", name: "DELETE", body: `DELETE FROM ${tb}\nWHERE ${cond}` },
    { abbr: "crt", name: "CREATE TABLE", body: `CREATE TABLE ${tb} (\n\t${id},\n\t#{${t.tplPhCol}} VARCHAR(100)#{}\n)` },
    { abbr: "join", name: "SELECT ... JOIN", body: `SELECT #{*}\nFROM ${tb} a\nJOIN #{${t.tplPhOther}} b ON b.#{id} = a.#{id}\n#{}` },
  ];
  if (d === "db2i") {
    list.push(
      { abbr: "ffr", name: "FETCH FIRST n ROWS ONLY", body: "FETCH FIRST #{10} ROWS ONLY" },
      { abbr: "vct", name: "VALUES CURRENT TIMESTAMP", body: "VALUES CURRENT TIMESTAMP" },
    );
  }
  return list;
}

// cache dos templates do usuário (carregado uma vez; o gerenciador atualiza)
let user: UserTemplate[] = [];
let loaded: Promise<void> | null = null;

export function loadUserTemplates(force = false): Promise<void> {
  if (!loaded || force) {
    loaded = editorApi.templatesLoad().then((l) => { user = l; }, () => { user = []; });
  }
  return loaded;
}

export function setUserTemplates(l: UserTemplate[]) {
  user = l;
  loaded = Promise.resolve();
}

/** Templates ativos no dialeto: os do usuário substituem embutidos de mesma abreviação. */
export function templatesFor(d: DriverKind | null): (Template & { user: boolean })[] {
  const mine = user.filter((u) => u.dialect === "all" || u.dialect === d).map((u) => ({ ...u, user: true }));
  const taken = new Set(mine.map((u) => u.abbr.toLowerCase()));
  return [...mine, ...builtins(d).filter((b) => !taken.has(b.abbr.toLowerCase())).map((b) => ({ ...b, user: false }))];
}

/** `${var}` no corpo fica literal (variável do SQL, não campo do snippet). */
const keepVars = (body: string) => body.replace(/\$\{/g, "$\\{");

export function templateSource(dialect: () => DriverKind | null): CompletionSource {
  loadUserTemplates();
  return (cx) => {
    const w = cx.matchBefore(/\w+/);
    if (!w && !cx.explicit) return null;
    const from = w?.from ?? cx.pos;
    const prev = cx.state.sliceDoc(Math.max(0, from - 1), from);
    if (prev === "." || prev === "/") return null;
    const options: Completion[] = templatesFor(dialect()).map((tp) =>
      snippetCompletion(keepVars(tp.body), {
        label: tp.abbr,
        detail: `${t.tplDetail} ${tp.name}`,
        type: "text",
        boost: 2,
      }));
    return { from, options, validFor: /^\w*$/ };
  };
}
