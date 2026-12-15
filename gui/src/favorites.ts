// Tabelas/views favoritas por conexão (aparecem no topo da conexão na árvore).
// Guardadas no localStorage: são preferência de tela, não configuração da conexão.
import { useSyncExternalStore } from "react";

const KEY = "rustql.favorites";
type Favs = Record<string, string[][]>; // conexão -> caminhos na árvore

let favs: Favs = (() => {
  try { return JSON.parse(localStorage.getItem(KEY) ?? "{}") as Favs; } catch { return {}; }
})();
const subs = new Set<() => void>();
const save = (v: Favs) => {
  favs = v;
  try { localStorage.setItem(KEY, JSON.stringify(v)); } catch { /* sem espaço: fica só na memória */ }
  subs.forEach((f) => f());
};
const same = (a: string[], b: string[]) => a.length === b.length && a.every((x, i) => x === b[i]);

export function useFavorites(): Favs {
  return useSyncExternalStore((cb) => { subs.add(cb); return () => { subs.delete(cb); }; }, () => favs);
}

export const isFavorite = (f: Favs, connId: string, path: string[]) => (f[connId] ?? []).some((p) => same(p, path));

export function toggleFavorite(connId: string, path: string[]) {
  const cur = favs[connId] ?? [];
  const next = cur.some((p) => same(p, path)) ? cur.filter((p) => !same(p, path)) : [...cur, path];
  save({ ...favs, [connId]: next });
}
