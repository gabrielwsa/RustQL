// menu de contexto do grid: grupos com separador, submenus e atalhos à direita
import { useEffect, useLayoutEffect, useRef, useState } from "react";

export interface MenuItem {
  label: string;
  icon?: string;
  keys?: string;
  title?: string;
  disabled?: boolean;
  danger?: boolean;
  onClick?: () => void;
  sub?: MenuEntry[];
}
/** null/false = item escondido pelo contexto */
export type MenuEntry = MenuItem | "sep" | null | false | undefined;

/** tira escondidos e separadores sobrando (início, fim, repetidos) */
function clean(items: MenuEntry[]): (MenuItem | "sep")[] {
  const out: (MenuItem | "sep")[] = [];
  for (const it of items) {
    if (!it) continue;
    if (it === "sep" && (out.length === 0 || out[out.length - 1] === "sep")) continue;
    if (it !== "sep" && it.sub && clean(it.sub).length === 0) continue;
    out.push(it);
  }
  while (out[out.length - 1] === "sep") out.pop();
  return out;
}

interface Props {
  x: number;
  y: number;
  items: MenuEntry[];
  onClose(): void;
  /** submenu: borda esquerda do item pai, para abrir à esquerda se faltar espaço */
  flipX?: number;
}

// último fechamento por clique fora: o botão que abriu o menu usa para alternar (abrir/fechar)
let lastClose: { el: Node; at: number } | null = null;
/** true se o menu acabou de fechar por um clique neste botão (o clique não deve reabrir) */
export function justClosedBy(btn: Element): boolean {
  return !!lastClose && Date.now() - lastClose.at < 500 && btn.contains(lastClose.el);
}

export default function CtxMenu({ x, y, items, onClose, flipX }: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: 0, top: 0, ready: false }); // mede em 0,0: perto da borda o fixed encolhe e a largura sai errada
  const [open, setOpen] = useState<{ i: number; x: number; y: number; flip: number } | null>(null);
  const list = clean(items);

  // mantém o menu dentro da janela
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.left = "0px"; el.style.top = "0px";
    const r = el.getBoundingClientRect();
    let left = x, top = y;
    if (left + r.width > window.innerWidth - 4) left = flipX != null ? flipX - r.width : window.innerWidth - r.width - 4;
    if (top + r.height > window.innerHeight - 4) top = window.innerHeight - r.height - 4;
    setPos({ left: Math.max(4, left), top: Math.max(4, top), ready: true });
  }, [x, y, flipX]);

  // Esc fecha (só o menu raiz escuta)
  useEffect(() => {
    if (flipX != null) return;
    const k = (e: KeyboardEvent) => { if (e.key === "Escape") { e.preventDefault(); onClose(); } };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [flipX, onClose]);

  // clique fora (em qualquer lugar: grid, abas, árvore) ou janela perde o foco: fecha
  useEffect(() => {
    if (flipX != null) return;
    const down = (e: MouseEvent) => {
      if ((e.target as HTMLElement)?.closest?.(".gm-menu")) return;
      lastClose = { el: e.target as Node, at: Date.now() };
      onClose();
    };
    const blur = () => onClose();
    window.addEventListener("mousedown", down, true);
    window.addEventListener("blur", blur);
    return () => { window.removeEventListener("mousedown", down, true); window.removeEventListener("blur", blur); };
  }, [flipX, onClose]);

  const openSub = (i: number, el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    const m = ref.current!.getBoundingClientRect();
    // abre colado na borda do menu (direita, ou esquerda se faltar espaço) sem cobrir o pai
    setOpen({ i, x: m.right + 2, y: r.top - 4, flip: m.left - 2 });
  };

  const sub = open && list[open.i] !== "sep" ? (list[open.i] as MenuItem).sub : undefined;
  return (
    <>
      <div ref={ref} className="gm-menu" style={{ left: pos.left, top: pos.top, visibility: pos.ready ? "visible" : "hidden" }}
        onMouseDown={(e) => e.stopPropagation()} onContextMenu={(e) => e.preventDefault()}>
        {list.map((it, i) =>
          it === "sep" ? <div key={i} className="gm-sep" /> : (
            <button key={i} className={(it.danger ? "danger" : "") + (open?.i === i ? " open" : "")} disabled={it.disabled}
              title={it.title}
              onMouseEnter={(e) => { if (it.sub && !it.disabled) openSub(i, e.currentTarget); else setOpen(null); }}
              onClick={(e) => {
                if (it.sub) { if (open?.i !== i) openSub(i, e.currentTarget); return; } // hover já abriu: clique mantém aberto
                onClose();
                it.onClick?.();
              }}>
              <span className="gm-ic">{it.icon ?? ""}</span>
              <span className="gm-lb">{it.label}</span>
              <span className="gm-keys">{it.keys ?? ""}</span>
              <span className="gm-arrow">{it.sub ? "\uf054" : ""}</span>
            </button>
          ))}
      </div>
      {sub && open && <CtxMenu key={open.i} x={open.x} y={open.y} flipX={open.flip} items={sub} onClose={onClose} />}
    </>
  );
}
