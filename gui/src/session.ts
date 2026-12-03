// Sessão: abas, textos, cursor e conexões abertas, para reabrir o app onde parou.
// Fica no localStorage; com "Restaurar sessão" desligado nada é gravado nem lido.

import { settings } from "./settings";

export interface SessionTab {
  id: number; title: string; connId: string | null; text: string; savedText: string; path?: string;
  entity?: string[]; dataOf?: string; data?: { path: string[]; where: string; orderBy: string };
  erd?: { base: string[]; focus: string[] | null };
}
export interface Session { v: 1; tabs: SessionTab[]; active: number; connected: string[]; cursors: Record<string, number> }

const KEY = "session";

/** cursor por aba (posição no texto); o editor lê ao abrir e grava ao mover */
export const cursors = new Map<string, number>();

export function loadSession(): Session | null {
  if (!settings().restoreSession) return null;
  try {
    const s = JSON.parse(localStorage.getItem(KEY) ?? "null") as Session | null;
    if (!s || s.v !== 1 || !Array.isArray(s.tabs)) return null;
    for (const [k, v] of Object.entries(s.cursors ?? {})) if (typeof v === "number") cursors.set(k, v);
    return s;
  } catch { return null; }
}

export function saveSession(tabs: SessionTab[], active: number, connected: string[]) {
  if (!settings().restoreSession) { localStorage.removeItem(KEY); return; }
  const ids = new Set(tabs.map((t) => String(t.id)));
  const cur: Record<string, number> = {};
  for (const [k, v] of cursors) if (ids.has(k)) cur[k] = v;
  const s: Session = {
    v: 1,
    tabs: tabs.map(({ id, title, connId, text, savedText, path, entity, dataOf, data, erd }) => ({ id, title, connId, text, savedText, path, entity, dataOf, data, erd })),
    active, connected, cursors: cur,
  };
  try { localStorage.setItem(KEY, JSON.stringify(s)); } catch { /* cheio: fica a sessão anterior */ }
}
