// Barra de título própria (janela sem decoração do sistema): botões da janela, arrastar e
// redimensionar pelas bordas. Configurações > Aparência pode voltar para a barra do sistema.
import { useEffect, useState, type ReactElement } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "../i18n";
import { inTauri, maxListeners, maxState, ownTitlebar, watchMax, win } from "../windowChrome";

type Btn = "minimize" | "maximize" | "close";
type Dir = "East" | "North" | "NorthEast" | "NorthWest" | "South" | "SouthEast" | "SouthWest" | "West";
interface Layout { left: Btn[]; right: Btn[] }

// lado/ordem dos botões como o sistema (KDE kwinrc / GNOME button-layout); lido uma vez
let layoutP: Promise<Layout> | null = null;
const fallback: Layout = { left: [], right: ["minimize", "maximize", "close"] };
function layout() {
  layoutP ??= inTauri() ? invoke<Layout>("window_buttons").catch(() => fallback) : Promise.resolve(fallback);
  return layoutP;
}

function useMaximized() {
  const [m, setM] = useState(maxState);
  useEffect(() => { watchMax(); maxListeners.add(setM); return () => { maxListeners.delete(setM); }; }, []);
  return m;
}

// liga/desliga junto com a opção de barra do sistema (classe no <html>)
function useOwn() {
  const [on, setOn] = useState(ownTitlebar);
  useEffect(() => {
    const mo = new MutationObserver(() => setOn(ownTitlebar()));
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () => mo.disconnect();
  }, []);
  return on && inTauri();
}

/** mousedown numa área vazia da barra (abas, cabeçalho da lateral): arrasta a janela; duplo clique maximiza */
export function dragWindow(e: React.MouseEvent) {
  if (e.button !== 0 || !ownTitlebar() || !inTauri()) return;
  const el = e.target as HTMLElement;
  if (el.closest("button, input, select, textarea, a, .tab, [data-no-drag]")) return;
  e.preventDefault();
  if (e.detail === 2) void win().toggleMaximize();
  else void win().startDragging();
}

const ICON: Record<Btn | "restore", ReactElement> = {
  minimize: <svg viewBox="0 0 10 10"><path d="M1 5.5h8" /></svg>,
  maximize: <svg viewBox="0 0 10 10"><rect x="1.5" y="1.5" width="7" height="7" /></svg>,
  restore: <svg viewBox="0 0 10 10"><rect x="1.5" y="3" width="5.5" height="5.5" /><path d="M3 3V1.5h5.5V7H7" /></svg>,
  close: <svg viewBox="0 0 10 10"><path d="M1.5 1.5l7 7M8.5 1.5l-7 7" /></svg>,
};

/** botões da janela de um dos lados (vazio se o sistema não põe nada ali) */
export function WindowControls({ side }: { side: "left" | "right" }) {
  const [btns, setBtns] = useState<Btn[]>([]);
  const on = useOwn();
  const max = useMaximized();
  useEffect(() => { void layout().then((l) => setBtns(l[side])); }, [side]);
  if (!on || btns.length === 0) return null;
  const act: Record<Btn, () => void> = {
    minimize: () => void win().minimize(),
    maximize: () => void win().toggleMaximize(),
    close: () => void win().close(),
  };
  const title: Record<Btn, string> = { minimize: t.winMinimize, maximize: max ? t.winRestore : t.winMaximize, close: t.winClose };
  return (
    <span className={"win-ctl " + side} data-no-drag>
      {btns.map((b) => (
        <button key={b} type="button" className={"win-btn " + b} title={title[b]} tabIndex={-1} onClick={act[b]}>
          {b === "maximize" && max ? ICON.restore : ICON[b]}
        </button>
      ))}
    </span>
  );
}

const EDGES: [string, Dir][] = [
  ["n", "North"], ["s", "South"], ["e", "East"], ["w", "West"],
  ["ne", "NorthEast"], ["nw", "NorthWest"], ["se", "SouthEast"], ["sw", "SouthWest"],
];

/** alças finas nas bordas para redimensionar a janela sem decoração */
export function ResizeEdges() {
  const on = useOwn();
  const max = useMaximized();
  if (!on || max) return null;
  return (
    <div className="win-edges">
      {EDGES.map(([k, d]) => (
        <div key={k} className={"win-edge " + k} onMouseDown={(e) => { if (e.button === 0) { e.preventDefault(); void win().startResizeDragging(d); } }} />
      ))}
    </div>
  );
}
