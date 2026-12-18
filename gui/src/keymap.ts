// Atalhos de teclado: ações, combinações padrão e as alteradas pelo usuário (settings.keys).
// Combinação normalizada: "Ctrl+Alt+Shift+Meta+Tecla" (letras maiúsculas).
import { useSyncExternalStore } from "react";
import { settings, subscribe } from "./settings";
import { t } from "./i18n";

export type KeyArea = "general" | "editor" | "grid";

export interface KeyAction {
  id: string;
  area: KeyArea;
  label: () => string;
  def: string;
  /** comando do CodeMirror (CodeEditor.tsx monta o keymap a partir daqui) */
  cm?: boolean;
}

export const ACTIONS: KeyAction[] = [
  // geral
  { id: "app.quickOpen", area: "general", label: () => t.kQuickOpen, def: "Ctrl+K" },
  { id: "app.scripts", area: "general", label: () => t.kScripts, def: "F3" },
  { id: "app.newScript", area: "general", label: () => t.newScript, def: "Ctrl+N" },
  { id: "app.closeTab", area: "general", label: () => t.kCloseTab, def: "Ctrl+W" },
  { id: "app.nextTab", area: "general", label: () => t.kNextTab, def: "Ctrl+Tab" },
  { id: "app.prevTab", area: "general", label: () => t.kPrevTab, def: "Ctrl+Shift+Tab" },
  { id: "app.tabList", area: "general", label: () => t.tabList, def: "Ctrl+Shift+A" },
  { id: "app.reopenTab", area: "general", label: () => t.kReopenTab, def: "Ctrl+Shift+T" },
  // editor SQL
  { id: "editor.run", area: "editor", label: () => t.execStatement, def: "Ctrl+Enter" },
  { id: "editor.runNewTab", area: "editor", label: () => t.edRunNewTab, def: "Ctrl+\\" },
  { id: "editor.runScript", area: "editor", label: () => t.execScript, def: "Alt+X" },
  { id: "editor.runSelection", area: "editor", label: () => t.edRunSelection, def: "Ctrl+Shift+Enter" },
  { id: "editor.cancel", area: "editor", label: () => t.kCancelQuery, def: "Ctrl+Shift+X" },
  { id: "editor.explain", area: "editor", label: () => t.edExplain, def: "Ctrl+Shift+E" },
  { id: "editor.format", area: "editor", label: () => t.edFormat, def: "Ctrl+Shift+F" },
  { id: "editor.history", area: "editor", label: () => t.edHistory, def: "Ctrl+H" },
  { id: "editor.open", area: "editor", label: () => t.edOpen, def: "Ctrl+O" },
  { id: "editor.save", area: "editor", label: () => t.edSave, def: "Ctrl+S" },
  { id: "editor.saveAs", area: "editor", label: () => t.kSaveAs, def: "Ctrl+Shift+S" },
  { id: "editor.comment", area: "editor", label: () => t.kComment, def: "Ctrl+/", cm: true },
  { id: "editor.complete", area: "editor", label: () => t.kComplete, def: "Ctrl+Space", cm: true },
  { id: "editor.find", area: "editor", label: () => t.kFind, def: "Ctrl+F", cm: true },
  { id: "editor.deleteLine", area: "editor", label: () => t.kDeleteLine, def: "Ctrl+Shift+K", cm: true },
  { id: "editor.selectNext", area: "editor", label: () => t.kSelectNext, def: "Ctrl+D", cm: true },
  // grid de resultados
  { id: "grid.save", area: "grid", label: () => t.kGridSave, def: "Ctrl+S" },
  { id: "grid.edit", area: "grid", label: () => t.geEditCell, def: "F2" },
  { id: "grid.setNull", area: "grid", label: () => t.geSetNull, def: "Shift+Delete" },
  { id: "grid.deleteRow", area: "grid", label: () => t.gmDelRows, def: "Delete" },
  { id: "grid.addRow", area: "grid", label: () => t.geAddRow, def: "Insert" },
  { id: "grid.dupRow", area: "grid", label: () => t.geDupRow, def: "Ctrl+D" },
  { id: "grid.copy", area: "grid", label: () => t.gridCopy, def: "Ctrl+C" },
  { id: "grid.cut", area: "grid", label: () => t.gmCut, def: "Ctrl+X" },
  { id: "grid.copyHeader", area: "grid", label: () => t.gridCopyHeader, def: "Ctrl+Shift+C" },
  { id: "grid.paste", area: "grid", label: () => t.gmPaste, def: "Ctrl+V" },
  { id: "grid.openForeign", area: "grid", label: () => t.fkOpenKey, def: "F4" },
  { id: "grid.goToColumn", area: "grid", label: () => t.gmGoCol, def: "Ctrl+G" },
  { id: "grid.selectAll", area: "grid", label: () => t.gridSelectAll, def: "Ctrl+A" },
  { id: "grid.record", area: "grid", label: () => t.gridRecord, def: "Alt+R" },
  { id: "grid.refresh", area: "grid", label: () => t.kRefresh, def: "F5" },
  { id: "data.where", area: "grid", label: () => t.kFocusWhere, def: "Ctrl+L" },
];

const byId = new Map(ACTIONS.map((a) => [a.id, a]));

// teclas de pontuação pela posição física (o e.key muda com Shift)
const CODE_KEYS: Record<string, string> = {
  Backslash: "\\", IntlBackslash: "\\", Slash: "/", Comma: ",", Period: ".", Minus: "-", Equal: "=",
  BracketLeft: "[", BracketRight: "]", Semicolon: ";", Quote: "'", Backquote: "`", Space: "Space",
};
const ALIASES: Record<string, string> = { " ": "Space", Del: "Delete", Esc: "Escape", Return: "Enter", Ins: "Insert" };
const MODS = ["Control", "Shift", "Alt", "Meta", "AltGraph", "OS"];

/** Tecla principal do evento; null = só modificador. */
function keyName(e: KeyboardEvent | React.KeyboardEvent): string | null {
  if (MODS.includes(e.key)) return null;
  const m = /^(?:Key([A-Z])|Digit(\d))$/.exec(e.code);
  if (m) return m[1] ?? m[2];
  if (e.key.length === 1 && e.key !== " " && !e.shiftKey && !/[a-z0-9]/i.test(e.key)) return e.key;
  if (CODE_KEYS[e.code]) return CODE_KEYS[e.code];
  const k = ALIASES[e.key] ?? e.key;
  return k.length === 1 ? k.toUpperCase() : k;
}

/** "Ctrl+Shift+E" a partir do evento; null = só modificador. */
export function comboOf(e: KeyboardEvent | React.KeyboardEvent): string | null {
  const k = keyName(e);
  if (!k) return null;
  return [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Meta", k].filter(Boolean).join("+");
}

/** Normaliza o texto de uma combinação (ordem dos modificadores, maiúsculas). */
export function normalize(combo: string): string {
  if (!combo.trim()) return "";
  const parts = combo.split(/\+(?!$)/).map((p) => p.trim()).filter(Boolean);
  const low = parts.map((p) => p.toLowerCase());
  const has = (...n: string[]) => low.some((p) => n.includes(p));
  let key = parts.filter((_, i) => !["ctrl", "control", "mod", "alt", "shift", "meta", "cmd"].includes(low[i])).pop() ?? "";
  key = ALIASES[key] ?? key;
  if (key.length === 1) key = key.toUpperCase();
  else key = key.charAt(0).toUpperCase() + key.slice(1);
  return [has("ctrl", "control", "mod") && "Ctrl", has("alt") && "Alt", has("shift") && "Shift", has("meta", "cmd") && "Meta", key]
    .filter(Boolean).join("+");
}

/** Combinação atual da ação ("" = sem atalho). */
export function binding(id: string, keys: Record<string, string> = settings().keys): string {
  const v = keys[id];
  return v !== undefined ? normalize(v) : normalize(byId.get(id)?.def ?? "");
}

/** O evento aciona a ação? */
export function match(e: KeyboardEvent | React.KeyboardEvent, id: string): boolean {
  const b = binding(id);
  return !!b && comboOf(e) === b;
}

/** Primeira ação da área acionada pelo evento. */
export function matchArea(e: KeyboardEvent | React.KeyboardEvent, area: KeyArea): string | null {
  const c = comboOf(e);
  if (!c) return null;
  return ACTIONS.find((a) => a.area === area && binding(a.id) === c)?.id ?? null;
}

/** Texto para menus e dicas ("" quando sem atalho). */
export const keyHint = (id: string) => binding(id).replace(/\bDelete\b/, "Del");

/** "título (atalho)" */
export const withKey = (label: string, id: string) => (binding(id) ? `${label} (${keyHint(id)})` : label);

/** atalho usado: acende por um instante os botões da ação (marcados com data-key="<id>").
 *  Procura só no bloco de onde veio a tecla (grid, aba), para não acender o das outras abas.
 *  A duração vem de --anim-slow: com as animações desligadas não acende. */
export function flashKey(id: string, from?: EventTarget | null) {
  const root: ParentNode = (from instanceof Element && from.closest(".grid-box, .tab-pane")) || document;
  root.querySelectorAll<HTMLElement>(`[data-key="${id}"]`).forEach((b) => {
    b.classList.remove("key-flash");
    void b.offsetWidth; // reinicia a animação se a tecla for repetida
    b.classList.add("key-flash");
    b.addEventListener("animationend", () => b.classList.remove("key-flash"), { once: true });
  });
}

/** Ações com a mesma combinação na mesma área (Geral conflita com todas). */
export function conflicts(id: string, keys: Record<string, string>): KeyAction[] {
  const a = byId.get(id);
  const b = binding(id, keys);
  if (!a || !b) return [];
  return ACTIONS.filter((x) => x.id !== id && binding(x.id, keys) === b
    && (x.area === a.area || x.area === "general" || a.area === "general"));
}

/** Formato do CodeMirror: "Ctrl-Shift-k". */
export function toCodeMirror(combo: string): string | null {
  const n = normalize(combo);
  if (!n) return null;
  const parts = n.split(/\+(?!$)/);
  let key = parts.pop()!;
  if (key.length === 1) key = key.toLowerCase();
  return [...parts, key].join("-");
}

/** Re-renderiza quando os atalhos mudam; devolve as alterações atuais. */
export function useKeymap(): Record<string, string> {
  return useSyncExternalStore(subscribe, () => settings().keys);
}
