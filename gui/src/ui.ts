// Comportamentos globais da interface:
// - transição curta (opacidade + 4px) ao abrir diálogos, menus, listas e o painel de valor;
// - o foco volta para onde estava quando um diálogo/menu fecha.
// Animado por requestAnimationFrame: o WebKitGTK desliga animações de CSS quando o
// desktop está com animações desligadas.

const FADE_IN = ".dialog, .qo, .tl-box, .gm-menu, .menu, .sel-list, .value-panel, .toast-host .toast-x";
const POPUP = ".overlay, .gm-menu, .menu, .sel-list";

function fadeIn(el: HTMLElement, ms = 130, dy = 4) {
  const t0 = performance.now();
  el.style.opacity = "0";
  const step = (now: number) => {
    const k = Math.min(1, (now - t0) / ms);
    const e = 1 - (1 - k) * (1 - k); // desacelera no fim
    el.style.opacity = String(e);
    el.style.translate = k < 1 ? `0 ${((1 - e) * dy).toFixed(2)}px` : "";
    if (k < 1) requestAnimationFrame(step);
    else el.style.opacity = "";
  };
  requestAnimationFrame(step);
}

let installed = false;

export function installUi() {
  if (installed) return;
  installed = true;

  // último elemento com foco fora de diálogos/menus
  let last: HTMLElement | null = null;
  document.addEventListener("focusin", (e) => {
    const el = e.target as HTMLElement;
    if (el && el !== document.body && !el.closest(POPUP)) last = el;
  }, true);

  const obs = new MutationObserver((list) => {
    let closed = false;
    for (const m of list) {
      m.addedNodes.forEach((n) => {
        if (!(n instanceof HTMLElement)) return;
        if (n.matches(FADE_IN)) fadeIn(n);
        else if (n.matches(".overlay")) { const d = n.querySelector<HTMLElement>(FADE_IN); if (d) fadeIn(d); fadeIn(n, 110, 0); }
      });
      m.removedNodes.forEach((n) => {
        if (n instanceof HTMLElement && (n.matches(POPUP) || (n.childElementCount < 40 && n.querySelector(POPUP)))) closed = true;
      });
    }
    // fechou diálogo/menu e o foco caiu no vazio: volta para onde estava
    if (closed) {
      requestAnimationFrame(() => {
        const a = document.activeElement;
        if ((!a || a === document.body) && last?.isConnected) last.focus({ preventScroll: true });
      });
    }
  });
  obs.observe(document.body, { childList: true, subtree: true });
}
