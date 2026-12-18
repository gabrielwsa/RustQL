// Preferências do usuário (localStorage). Mudanças visuais valem na hora;
// o idioma recarrega a janela.
import { setSystemTitlebar } from "./windowChrome";

export type Lang = "auto" | "pt" | "es" | "en";
export type TableClick = "data" | "entity";
export type CursorStyle = "block" | "line" | "underline";
export type TintStyle = "frame" | "fill";
export type OwnTitlebar = "tabs" | "bar";

export interface Settings {
  lang: Lang;
  uiFont: number;      // px da interface
  editorFont: number;  // px do editor SQL
  gridFont: number;    // px do grid de resultados
  uiFamily: string;    // fonte da interface (grid, menus...); "" = RustQL Mono embutida
  editorFamily: string; // fonte do editor SQL e dos campos WHERE/ORDER BY; "" = RustQL Mono
  accent: string;      // cor de destaque
  pageSize: number;    // linhas por busca
  keywordUpper: boolean; // formatar: palavras-chave em maiúsculas
  indent: number;      // formatar: espaços de recuo
  tableClick: TableClick; // clique simples na tabela
  radius: number;      // px dos cantos (0 = retos)
  tintOn: boolean;     // pintar fundo pela cor do perfil da conexão
  tintStrength: number; // antigo (Fraca/Média/Forte); só para migrar
  tintPct: number;      // % da cor do perfil misturada no fundo (5–60)
  tintStyle: TintStyle; // moldura (borda + faixa com o perfil) ou fundo pintado
  keys: Record<string, string>; // atalhos alterados (keymap.ts); "" = sem atalho
  restoreSession: boolean; // reabrir abas, textos e conexões de onde parou
  infiniteScroll: boolean; // grid busca a próxima página ao chegar no fim
  confirmNoWhere: boolean; // editor pergunta antes de UPDATE/DELETE sem WHERE (R5)
  typeColors: boolean; // dados do grid coloridos pelo tipo (número, booleano, data...)
  systemTitlebar: boolean; // barra de título do sistema (KDE/GNOME) em vez da própria do app
  ownTitlebar: OwnTitlebar; // barra própria: integrada às abas ou separada no topo (sem a do sistema)
  animations: boolean; // transições e animações da interface
  cursorStyle: CursorStyle; // cursor do editor SQL e dos campos WHERE/ORDER BY
}

export const DEFAULTS: Settings = {
  lang: "auto",
  uiFont: 14,
  editorFont: 15,
  gridFont: 14,
  uiFamily: "",
  editorFamily: "",
  accent: "#8fb4d8",
  pageSize: 200,
  keywordUpper: true,
  indent: 2,
  tableClick: "data",
  radius: 6,
  tintOn: true,
  tintStrength: 10,
  tintPct: 20,
  tintStyle: "frame",
  keys: {},
  restoreSession: true,
  infiniteScroll: true,
  confirmNoWhere: true,
  typeColors: true,
  systemTitlebar: true,
  ownTitlebar: "tabs",
  animations: true,
  cursorStyle: "block",
};

/** cores sugeridas para perfis */
export const TYPE_COLORS = ["#d05050", "#e08a3c", "#c8a040", "#6a9955", "#4a86c8", "#9a7ad0"];

/** cores sóbrias para o destaque */
export const ACCENTS = ["#8fb4d8", "#7fb8a4", "#c8a96a", "#b69ad6", "#d6929a", "#9aa4b2"];

const KEY = "settings";

/** Cores/política antigas (tipos Dev/Test/Prod), só para a migração para perfis. */
export function legacySettings(): { test_color: string; prod_color: string; prod_policy: "confirm" | "block" | "allow" } {
  let o: Record<string, unknown> = {};
  try { o = JSON.parse(localStorage.getItem(KEY) ?? "{}"); } catch { /* padrão */ }
  const str = (v: unknown, d: string) => (typeof v === "string" && /^#[0-9a-fA-F]{6}$/.test(v) ? v : d);
  const pol = o.prodPolicy === "block" || o.prodPolicy === "allow" ? o.prodPolicy : "confirm";
  return { test_color: str(o.colorTest, "#4a86c8"), prod_color: str(o.colorProd, "#d05050"), prod_policy: pol };
}

/** Linhas por busca: 10–10.000 (N5: 1.000.000 por página estourava a memória do webview) */
export const PAGE_MIN = 10, PAGE_MAX = 10_000;
export const clampPageSize = (n: number) => Math.min(PAGE_MAX, Math.max(PAGE_MIN, Math.round(n) || DEFAULTS.pageSize));

export function load(): Settings {
  try {
    const o = { ...DEFAULTS, ...JSON.parse(localStorage.getItem(KEY) ?? "{}") };
    if (typeof o.keys !== "object" || !o.keys) o.keys = {};
    // antes era Fraca/Média/Forte (6/10/16, usado em dobro): vira a porcentagem
    if (typeof o.tintPct !== "number") o.tintPct = typeof o.tintStrength === "number" ? o.tintStrength * 2 : 20;
    // valor gravado antes do limite (99999999 virava 1.000.000)
    o.pageSize = typeof o.pageSize === "number" && o.pageSize > 0 ? clampPageSize(o.pageSize) : DEFAULTS.pageSize;
    return o;
  } catch {
    return { ...DEFAULTS };
  }
}

let current = load();
const subs = new Set<(s: Settings) => void>();

export const settings = () => current;

export function save(s: Settings) {
  const langChanged = s.lang !== current.lang;
  current = s;
  localStorage.setItem(KEY, JSON.stringify(s));
  apply(s);
  subs.forEach((f) => f(s));
  if (langChanged) location.reload();
}

export function subscribe(f: (s: Settings) => void) {
  subs.add(f);
  return () => { subs.delete(f); };
}

/** Pilha de fontes: a escolhida e, atrás, a embutida (os ícones Nerd Font vêm dela). */
export function fontStack(name: string): string {
  // ícones sempre da "rustql icons" (largura certa), antes até da fonte escolhida
  const base = '"rustql mono", "JetBrainsMono Nerd Font", "JetBrains Mono", monospace';
  const n = name.trim().replace(/["\\]/g, "");
  return n ? `"rustql icons", "${n}", ${base}` : `"rustql icons", ${base}`;
}

/** Fontes sugeridas em Configurações (aparecem se estiverem instaladas). */
export const SUGGESTED_FONTS = [
  "Ubuntu", "Ubuntu Mono", "Ubuntu Sans", "Ubuntu Sans Mono", "Noto Sans", "Noto Sans Mono", "DejaVu Sans", "DejaVu Sans Mono",
  "Liberation Sans", "Liberation Mono", "Fira Code", "Fira Sans", "Fira Mono", "Source Code Pro", "Source Sans 3", "Hack",
  "Cascadia Code", "Cascadia Mono", "Inter", "Roboto", "Roboto Mono", "Cantarell", "IBM Plex Sans", "IBM Plex Mono",
  "Iosevka", "Victor Mono", "Monaspace Neon", "Inconsolata", "Menlo", "Consolas", "Segoe UI",
];

/** variáveis CSS usadas por styles.css */
export function apply(s: Settings = current) {
  const r = document.documentElement.style;
  r.setProperty("--ui-font", `${s.uiFont}px`);
  r.setProperty("--editor-font", `${s.editorFont}px`);
  r.setProperty("--grid-font", `${s.gridFont}px`);
  r.setProperty("--ui-family", fontStack(s.uiFamily));
  r.setProperty("--editor-family", fontStack(s.editorFamily));
  r.setProperty("--accent", s.accent);
  document.documentElement.dataset.cursor = s.cursorStyle;
  r.setProperty("--radius", `${s.radius}px`);
  r.setProperty("--radius-sm", `${Math.round(s.radius * 0.67)}px`);
  // quanto da cor do perfil entra no fundo (.tinted em styles.css)
  // moldura: sem tinta no fundo (a cor fica na borda e na faixa do topo)
  r.setProperty("--tint-pct", s.tintOn && s.tintStyle === "fill" ? `${Math.min(60, Math.max(5, s.tintPct))}%` : "0%");
  document.documentElement.classList.toggle("tint-frame", s.tintOn && s.tintStyle === "frame");
  document.documentElement.classList.toggle("type-colors", s.typeColors);
  setSystemTitlebar(s.systemTitlebar);
  // barra própria separada no topo (vale na hora; só aparece se a janela abriu sem a do sistema)
  document.documentElement.classList.toggle("tb-bar", s.ownTitlebar === "bar");
  document.documentElement.classList.toggle("no-anim", !s.animations);
}

/** animações ligadas (Aparência) e o sistema não pede menos movimento; usar em animações feitas por código */
export const animOn = () => current.animations && !window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
/** duração (ms) de uma variável de animação do CSS (--anim, --anim-fast...); 0 com as animações desligadas */
export function animMs(name = "--anim"): number {
  if (!animOn()) return 0;
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const n = parseFloat(v);
  return Number.isFinite(n) ? (v.endsWith("ms") ? n : n * 1000) : 0;
}
/** `behavior` de scrollTo/scrollBy/scrollIntoView conforme as animações */
export const scrollBehavior = (): ScrollBehavior => (animOn() ? "smooth" : "auto");

/** idioma efetivo (lido antes do i18n montar o dicionário) */
export function langCode(): "pt" | "es" | "en" {
  const l = current.lang;
  if (l !== "auto") return l;
  const n = navigator.language.toLowerCase();
  return n.startsWith("es") ? "es" : n.startsWith("pt") ? "pt" : n.startsWith("en") ? "en" : "pt";
}
