import { ReactNode, RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { t } from "../i18n";
import { withKey } from "../keymap";
import { dragWindow } from "./WindowFrame";
import { scrollBehavior } from "../settings";

// Faixa de abas: rola sem barra visível (roda do mouse vai para o lado), setas nas pontas
// só quando não cabe, e um botão com a lista de todas as abas (com busca).

export interface StripItem { id: number; label: string; hint?: string; dirty?: boolean }

interface Props {
  items: StripItem[];
  active: number;
  onPick(id: number): void;
  onClose(id: number): void;
  /** abre a lista por atalho (contador muda a cada pedido) */
  listReq: number;
  /** abas fechadas (mais recente primeiro) */
  closed: StripItem[];
  onReopen(id?: number): void;
  /** tira da lista de fechadas (sem id: limpa tudo) */
  onForget(id?: number): void;
  children: ReactNode; // as abas
  after?: ReactNode;   // botão de nova aba
}

const norm = (s: string) => s.toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "");

export default function TabStrip({ items, active, onPick, onClose, listReq, closed, onReopen, onForget, children, after }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const [edge, setEdge] = useState({ left: false, right: false });
  const [list, setList] = useState(false);
  const [hist, setHist] = useState(false);
  const listBtn = useRef<HTMLButtonElement>(null);
  const histBtn = useRef<HTMLButtonElement>(null);

  const measure = () => {
    const el = box.current;
    if (!el) return;
    const left = el.scrollLeft > 1, right = el.scrollLeft + el.clientWidth < el.scrollWidth - 1;
    setEdge((e) => (e.left === left && e.right === right ? e : { left, right }));
  };
  useLayoutEffect(measure);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    // roda do mouse vertical rola as abas para o lado
    const wheel = (e: WheelEvent) => {
      if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
      e.preventDefault();
      el.scrollLeft += e.deltaY;
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => { ro.disconnect(); el.removeEventListener("wheel", wheel); };
  }, []);

  // aba ativa sempre visível; também quando a faixa encolhe (setas aparecendo depois
  // de restaurar muitas abas), senão ela fica escondida embaixo do botão de lista
  const reveal = () => {
    const el = box.current?.querySelector<HTMLElement>(".tab.active");
    el?.scrollIntoView({ block: "nearest", inline: "nearest" });
  };
  useEffect(reveal, [active, items.length]);
  const overflowNow = edge.left || edge.right;
  useEffect(() => { requestAnimationFrame(reveal); }, [overflowNow]);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    let w = el.clientWidth;
    const ro = new ResizeObserver(() => { if (el.clientWidth !== w) { w = el.clientWidth; reveal(); } });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => { if (listReq) setList(true); }, [listReq]);

  // sublinhado da aba ativa: um só, que desliza até a aba escolhida (medido a cada render:
  // arrastar abas, fechar e renomear mudam a posição)
  const [ind, setInd] = useState<{ l: number; w: number; ready: boolean } | null>(null);
  useLayoutEffect(() => {
    const el = box.current?.querySelector<HTMLElement>(".tab.active");
    if (!el) { if (ind) setInd(null); return; }
    const l = el.offsetLeft, w = el.offsetWidth;
    if (!ind || ind.l !== l || ind.w !== w) setInd({ l, w, ready: !!ind });
  });

  const page = (d: number) => box.current?.scrollBy({ left: d * box.current.clientWidth * 0.7, behavior: scrollBehavior() });
  const overflow = edge.left || edge.right;

  return (
    <div className="tabs" onMouseDown={dragWindow}>
      {overflow && <button className="icon tabs-arrow" disabled={!edge.left} onClick={() => page(-1)}>{"\uf104"}</button>}
      <div className="tabs-scroll" ref={box} onScroll={measure}>
        {children}
        {ind && <span className={"tab-ind" + (ind.ready ? " ready" : "")} style={{ transform: `translateX(${ind.l}px) scaleX(${ind.w / 100})` }} aria-hidden="true" />}
      </div>
      {overflow && <button className="icon tabs-arrow" disabled={!edge.right} onClick={() => page(1)}>{"\uf105"}</button>}
      {items.length > 0 && (
        <button ref={listBtn} data-key="app.tabList" className={"icon tabs-list-btn" + (list ? " open" : "")} title={withKey(t.tabList, "app.tabList")} onClick={() => setList((v) => !v)}>
          {"\uf0c9"}{overflow && <span className="tabs-count">{items.length}</span>}
        </button>
      )}
      {closed.length > 0 && (
        <button ref={histBtn} data-key="app.reopenTab" className={"icon tabs-list-btn" + (hist ? " open" : "")} title={withKey(t.tabReopen, "app.reopenTab")} onClick={() => setHist((v) => !v)}>
          {"\uf1da"}
        </button>
      )}
      {after}
      {hist && closed.length > 0 && <TabList anchor={histBtn} title={t.tabClosedList} items={closed} active={-1} onPick={(id) => { setHist(false); onReopen(id); }}
        onClose={(id) => onForget(id)} closeTitle={t.tabForget} onClear={() => { onForget(); setHist(false); }} onDone={() => setHist(false)} />}
      {list && <TabList anchor={listBtn} items={items} active={active} onPick={(id) => { setList(false); onPick(id); }} onClose={onClose} onDone={() => setList(false)} />}
    </div>
  );
}

function TabList({ items, active, onPick, onClose, onDone, title, closeTitle, onClear, anchor }: {
  items: StripItem[]; active: number; onPick(id: number): void; onClose(id: number): void; onDone(): void;
  title?: string; closeTitle?: string; onClear?(): void; anchor: RefObject<HTMLButtonElement | null>;
}) {
  // abre logo abaixo do botão, alinhada à borda direita dele (sem passar da janela)
  const box = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number; maxH: number } | null>(null);
  useLayoutEffect(() => {
    const place = () => {
      const b = anchor.current?.getBoundingClientRect(), el = box.current;
      if (!b || !el) return;
      const w = el.offsetWidth, top = b.bottom + 2;
      setPos({ left: Math.max(4, Math.min(b.right - w, window.innerWidth - w - 4)), top, maxH: window.innerHeight - top - 8 });
    };
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [anchor]);
  const [q, setQ] = useState("");
  const words = norm(q).split(/\s+/).filter(Boolean);
  const shown = items.filter((x) => words.every((w) => norm(x.label + " " + (x.hint ?? "")).includes(w)));
  const [hi, setHi] = useState(() => Math.max(0, items.findIndex((x) => x.id === active)));
  const ul = useRef<HTMLDivElement>(null);
  useEffect(() => { setHi(q ? 0 : Math.max(0, items.findIndex((x) => x.id === active))); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [q]);
  useEffect(() => { ul.current?.querySelector(".tl-row.hi")?.scrollIntoView({ block: "nearest" }); }, [hi, q]);

  return createPortal(
    <div className="overlay tl-overlay tl-anchored" onMouseDown={onDone}>
      <div className="tl-box" ref={box} style={pos ? { left: pos.left, top: pos.top, maxHeight: pos.maxH } : { left: -9999, top: 0 }} onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") { e.preventDefault(); onDone(); }
          else if (e.key === "ArrowDown") { e.preventDefault(); setHi((h) => Math.min(shown.length - 1, h + 1)); }
          else if (e.key === "ArrowUp") { e.preventDefault(); setHi((h) => Math.max(0, h - 1)); }
          else if (e.key === "Enter" && shown[hi]) { e.preventDefault(); onPick(shown[hi].id); }
        }}>
        <div className="tl-search">
          <span className="tl-ic">{"\uf002"}</span>
          <input autoFocus value={q} spellCheck={false} placeholder={t.tabListSearch} onChange={(e) => setQ(e.target.value)} />
          <span className="muted small">{shown.length}/{items.length}</span>
        </div>
        {title && (
          <div className="tl-title muted small">
            <span>{"\uf1da"} {title}</span>
            {onClear && <button className="link small" onClick={onClear}>{t.tabClearClosed}</button>}
          </div>
        )}
        <div className="tl-list" ref={ul}>
          {shown.map((x, i) => (
            <div key={x.id} className={"tl-row" + (i === hi ? " hi" : "") + (x.id === active ? " cur" : "")}
              title={x.hint} onMouseEnter={() => setHi(i)} onClick={() => onPick(x.id)}>
              <span className="tl-name">{x.label}{x.dirty && <span className="tab-dirty"> *</span>}</span>
              {x.hint && <span className="tl-hint muted">{x.hint.split("\n")[0]}</span>}
              <button className="icon" title={closeTitle ?? t.tabClose} onClick={(e) => { e.stopPropagation(); onClose(x.id); }}>{"\uf00d"}</button>
            </div>
          ))}
          {shown.length === 0 && <div className="tl-empty muted">{t.tabListNone}</div>}
        </div>
      </div>
    </div>,
    document.body,
  );
}
