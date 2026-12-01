import { Children, isValidElement, ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, ReactElement } from "react";
import { createPortal } from "react-dom";

// Lista de escolha com o tema do app. O <select> nativo do WebKitGTK abre um menu do GTK
// (claro, fonte do sistema) que o CSS não alcança; este desenha a lista no próprio app.
// Mesma API do <select> usada no projeto: value, onChange(e.target.value), <option>, <optgroup>.

type Opt = { value: string; label: ReactNode; text: string; disabled: boolean; group?: string };

interface Props {
  value: string | number;
  onChange(e: { target: { value: string } }): void;
  children: ReactNode;
  className?: string;
  style?: CSSProperties;
  title?: string;
  disabled?: boolean;
  autoFocus?: boolean;
}

const textOf = (n: ReactNode): string =>
  n == null || typeof n === "boolean" ? "" : typeof n === "string" || typeof n === "number" ? String(n)
    : Array.isArray(n) ? n.map(textOf).join("") : isValidElement(n) ? textOf((n.props as { children?: ReactNode }).children) : "";

/** <option>/<optgroup> (também dentro de arrays e fragments) em lista plana */
function collect(children: ReactNode, group?: string, out: Opt[] = []): Opt[] {
  Children.forEach(children, (ch) => {
    if (!isValidElement(ch)) return;
    const el = ch as ReactElement<{ value?: string | number; children?: ReactNode; disabled?: boolean; label?: string }>;
    if (el.type === "option") {
      const label = el.props.children;
      out.push({ value: String(el.props.value ?? textOf(label)), label, text: textOf(label), disabled: !!el.props.disabled, group });
    } else if (el.type === "optgroup") {
      collect(el.props.children, el.props.label, out);
    } else {
      collect(el.props.children, group, out);
    }
  });
  return out;
}

export default function Select({ value, onChange, children, className, style, title, disabled, autoFocus }: Props) {
  const opts = collect(children);
  const cur = String(value);
  const selIdx = opts.findIndex((o) => o.value === cur);
  const [open, setOpen] = useState(false);
  const [hi, setHi] = useState(0);
  const [pos, setPos] = useState<{ left: number; top: number; width: number; maxH: number; up: boolean } | null>(null);
  const btn = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const typed = useRef({ s: "", t: 0 });

  const enabled = (i: number) => i >= 0 && i < opts.length && !opts[i].disabled;
  const step = (from: number, d: number) => {
    for (let i = from + d; i >= 0 && i < opts.length; i += d) if (enabled(i)) return i;
    return from;
  };
  const pick = (i: number) => {
    if (!enabled(i)) return;
    setOpen(false);
    btn.current?.focus();
    if (opts[i].value !== cur) onChange({ target: { value: opts[i].value } });
  };
  const show = () => {
    if (disabled) return;
    setHi(selIdx >= 0 ? selIdx : step(-1, 1));
    setOpen(true);
  };

  // posição: embaixo do botão, ou em cima se não couber
  useLayoutEffect(() => {
    if (!open || !btn.current) return;
    const b = btn.current.getBoundingClientRect();
    const below = window.innerHeight - b.bottom - 8, above = b.top - 8;
    const up = below < 180 && above > below;
    setPos({ left: Math.min(b.left, window.innerWidth - Math.max(b.width, 160) - 4), top: up ? b.top - 2 : b.bottom + 2, width: b.width, maxH: Math.min(340, up ? above : below), up });
  }, [open]);

  // fecha ao clicar fora, rolar fora da lista, redimensionar ou perder o foco da janela
  useEffect(() => {
    if (!open) return;
    const out = (e: Event) => {
      const t = e.target as Node;
      if (list.current?.contains(t) || btn.current?.contains(t)) return;
      setOpen(false);
    };
    const close = () => setOpen(false);
    window.addEventListener("mousedown", out, true);
    window.addEventListener("scroll", out, true);
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    return () => {
      window.removeEventListener("mousedown", out, true);
      window.removeEventListener("scroll", out, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
    };
  }, [open]);

  useEffect(() => {
    if (open) list.current?.querySelector<HTMLElement>(`[data-i="${hi}"]`)?.scrollIntoView({ block: "nearest" });
  }, [open, hi, pos]);

  const onKey = (e: React.KeyboardEvent) => {
    if (disabled) return;
    const k = e.key;
    if (!open) {
      if (k === "ArrowDown" || k === "ArrowUp" || k === "Enter" || k === " " || (k === "ArrowDown" && e.altKey)) { e.preventDefault(); show(); }
      return;
    }
    if (k === "Escape") { e.preventDefault(); e.stopPropagation(); setOpen(false); }
    else if (k === "ArrowDown") { e.preventDefault(); setHi((h) => step(h, 1)); }
    else if (k === "ArrowUp") { e.preventDefault(); setHi((h) => step(h, -1)); }
    else if (k === "Home") { e.preventDefault(); setHi(step(-1, 1)); }
    else if (k === "End") { e.preventDefault(); setHi(step(opts.length, -1)); }
    else if (k === "PageDown") { e.preventDefault(); setHi((h) => { let x = h; for (let n = 0; n < 8; n++) x = step(x, 1); return x; }); }
    else if (k === "PageUp") { e.preventDefault(); setHi((h) => { let x = h; for (let n = 0; n < 8; n++) x = step(x, -1); return x; }); }
    else if (k === "Enter" || k === " ") { e.preventDefault(); pick(hi); }
    else if (k === "Tab") { setOpen(false); }
    else if (k.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      // digitar vai até a opção que começa com o texto
      const now = Date.now();
      typed.current = { s: (now - typed.current.t < 700 ? typed.current.s : "") + k.toLowerCase(), t: now };
      const q = typed.current.s;
      const i = opts.findIndex((o, n) => !o.disabled && n >= 0 && o.text.toLowerCase().startsWith(q));
      if (i >= 0) setHi(i);
    }
  };

  const label = selIdx >= 0 ? opts[selIdx].label : "";
  let lastGroup: string | undefined;

  return (
    <>
      <button ref={btn} type="button" className={"sel" + (className ? " " + className : "") + (open ? " open" : "")}
        style={style} title={title} disabled={disabled} autoFocus={autoFocus}
        onMouseDown={(e) => { if (e.button === 0) { e.preventDefault(); btn.current?.focus(); if (open) setOpen(false); else show(); } }}
        onKeyDown={onKey}>
        <span className="sel-label">{label}</span>
        <span className="sel-caret">{"\uf0d7"}</span>
      </button>
      {open && pos && createPortal(
        <div ref={list} className={"sel-list" + (pos.up ? " up" : "")} role="listbox"
          style={{ left: pos.left, top: pos.up ? undefined : pos.top, bottom: pos.up ? window.innerHeight - pos.top : undefined, minWidth: pos.width, maxHeight: pos.maxH }}
          onMouseDown={(e) => e.preventDefault()}>
          {opts.map((o, i) => {
            const head = o.group !== lastGroup && o.group ? <div key={"g" + i} className="sel-group">{o.group}</div> : null;
            lastGroup = o.group;
            return [
              head,
              <div key={i} data-i={i} role="option" aria-selected={i === selIdx}
                className={"sel-opt" + (i === hi ? " hi" : "") + (i === selIdx ? " cur" : "") + (o.disabled ? " dis" : "") + (o.group ? " in-group" : "")}
                onMouseEnter={() => !o.disabled && setHi(i)} onClick={() => pick(i)}>
                <span className="sel-check">{i === selIdx ? "\uf00c" : ""}</span>
                <span className="sel-text">{o.label}</span>
              </div>,
            ];
          })}
        </div>,
        document.body,
      )}
    </>
  );
}
