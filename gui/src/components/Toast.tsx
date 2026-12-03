// Aviso curto que some sozinho (salvo, copiado...), no canto de baixo. Erros não
// usam isto: ficam onde a ação aconteceu (faixa do grid, Log do editor).

let host: HTMLDivElement | null = null;

export function toast(text: string, ms = 2600) {
  if (!host) {
    host = document.createElement("div");
    host.className = "toast-host";
    document.body.appendChild(host);
  }
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = text;
  host.appendChild(el);
  // mais de 3 na tela: some o mais antigo
  while (host.children.length > 3) host.firstElementChild?.remove();
  fade(el, 0, 1, 140);
  setTimeout(() => fade(el, 1, 0, 220, () => el.remove()), ms);
}

/** opacidade por requestAnimationFrame (WebKitGTK desliga animações de CSS) */
function fade(el: HTMLElement, a: number, b: number, ms: number, done?: () => void) {
  const t0 = performance.now();
  const step = (now: number) => {
    const k = Math.min(1, (now - t0) / ms);
    el.style.opacity = String(a + (b - a) * k);
    el.style.transform = `translateY(${(1 - (b > a ? k : 1 - k)) * 6}px)`;
    if (k < 1) requestAnimationFrame(step);
    else done?.();
  };
  requestAnimationFrame(step);
}
