// Pastas do navegador (conexões) e do painel Scripts: nome e cor.
// Conexões: a pasta de cada uma fica na própria conexão (campo `folder`); aqui ficam as cores
// e as pastas vazias. Scripts: pastas virtuais (o arquivo continua na pasta Scripts); aqui
// ficam a lista de pastas, as cores e em qual pasta está cada script.
import { useSyncExternalStore } from "react";

const KEY = "rustql.folders";
export type FolderKind = "conn" | "script";
interface Store {
  conn: Record<string, { color: string }>;
  script: Record<string, { color: string }>;
  /** nome do arquivo do script -> pasta */
  scriptIn: Record<string, string>;
}

let store: Store = (() => {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Store>;
    return { conn: v.conn ?? {}, script: v.script ?? {}, scriptIn: v.scriptIn ?? {} };
  } catch { return { conn: {}, script: {}, scriptIn: {} }; }
})();
const subs = new Set<() => void>();
const save = (v: Store) => {
  store = v;
  try { localStorage.setItem(KEY, JSON.stringify(v)); } catch { /* sem espaço */ }
  subs.forEach((f) => f());
};

export function useFolders(): Store {
  return useSyncExternalStore((cb) => { subs.add(cb); return () => { subs.delete(cb); }; }, () => store);
}

export const folderColor = (kind: FolderKind, name: string) => store[kind][name]?.color ?? "";

/** cria ou altera (renomear move as entradas; para conexões, quem grava as conexões é o chamador) */
export function putFolder(kind: FolderKind, name: string, color: string, old?: string) {
  const list = { ...store[kind] };
  if (old && old !== name) {
    delete list[old];
    // subpastas ("old/x") acompanham o novo nome
    for (const k of Object.keys(list)) if (k.startsWith(old + "/")) { list[name + k.slice(old.length)] = list[k]; delete list[k]; }
  }
  list[name] = { color };
  let scriptIn = store.scriptIn;
  if (kind === "script" && old && old !== name) {
    scriptIn = Object.fromEntries(Object.entries(scriptIn).map(([f, d]) => [f, d === old ? name : d]));
  }
  save({ ...store, [kind]: list, scriptIn });
}

/** apaga a pasta e as subpastas ("name/x"); os itens delas saem para a raiz */
export function dropFolder(kind: FolderKind, name: string) {
  const list = { ...store[kind] };
  for (const k of Object.keys(list)) if (k === name || k.startsWith(name + "/")) delete list[k];
  const scriptIn = kind === "script" ? Object.fromEntries(Object.entries(store.scriptIn).filter(([, d]) => d !== name)) : store.scriptIn;
  save({ ...store, [kind]: list, scriptIn });
}

/** script para uma pasta ("" = sem pasta) */
export function moveScript(file: string, folder: string) {
  const scriptIn = { ...store.scriptIn };
  if (folder) scriptIn[file] = folder; else delete scriptIn[file];
  save({ ...store, scriptIn });
}

/** script renomeado: a pasta acompanha */
export function renameScriptFile(from: string, to: string) {
  if (!(from in store.scriptIn)) return;
  const scriptIn = { ...store.scriptIn, [to]: store.scriptIn[from] };
  delete scriptIn[from];
  save({ ...store, scriptIn });
}
