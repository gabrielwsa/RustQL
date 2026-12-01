// Perfis de conexão (cor + política de alteração), guardados no backend (profiles.json).
import { useSyncExternalStore } from "react";
import { api, ConnectionConfig, EditPolicy, Profile } from "./api";
import { legacySettings } from "./settings";

let list: Profile[] = [];
const subs = new Set<() => void>();
const emit = (v: Profile[]) => { list = v; subs.forEach((f) => f()); };

export const profiles = () => list;

export function useProfiles(): Profile[] {
  return useSyncExternalStore((cb) => { subs.add(cb); return () => { subs.delete(cb); }; }, () => list);
}

/** Carrega (e na primeira vez migra os tipos antigos Dev/Test/Prod). */
export async function initProfiles() { emit(await api.profilesInit(legacySettings())); }
export async function saveProfile(p: Profile) { emit(await api.saveProfile(p)); }
export async function deleteProfile(id: string) { emit(await api.deleteProfile(id)); }

type HasProfile = Pick<ConnectionConfig, "profile_id"> | null | undefined;

export const profileOf = (c: HasProfile, ps: Profile[] = list): Profile | null =>
  (c?.profile_id ? ps.find((p) => p.id === c.profile_id) ?? null : null);

/** sem perfil = sem restrição */
export const policyOf = (c: HasProfile): EditPolicy => profileOf(c)?.policy ?? "allow";

/** Fundo colorido pelo perfil: classe .tinted + cor em --pc (força em --tint-pct). */
export function tint(c: HasProfile, ps: Profile[] = list): { cls: string; style: React.CSSProperties | undefined } {
  const p = profileOf(c, ps);
  if (!p?.color) return { cls: "", style: undefined };
  return { cls: " tinted", style: { ["--pc" as string]: p.color } as React.CSSProperties };
}
