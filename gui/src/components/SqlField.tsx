import { forwardRef, useMemo, useRef, useState } from "react";

// Campo de uma linha (WHERE / ORDER BY da aba de dados) com autocompletar de colunas.
// Sugere as colunas da tabela e algumas palavras-chave para a palavra sob o cursor.

export interface FieldCol { name: string; type_name: string }

interface Props {
  className?: string;
  value: string;
  placeholder?: string;
  columns: FieldCol[];
  keywords: string[];
  onChange(v: string): void;
  /** teclas que o autocompletar não usou (Enter para aplicar, Esc para limpar) */
  onKeyDown?(e: React.KeyboardEvent<HTMLInputElement>): void;
}

type Item = { label: string; detail: string; kw: boolean };

/** palavra sob o cursor (letras, números, _, $, #, @) */
function wordAt(s: string, pos: number) {
  let a = pos;
  while (a > 0 && /[\w$#@]/.test(s[a - 1])) a--;
  return { from: a, word: s.slice(a, pos) };
}

/** dentro de '...'? (conta aspas antes do cursor) */
const inString = (s: string, pos: number) => (s.slice(0, pos).match(/'/g)?.length ?? 0) % 2 === 1;

const SqlField = forwardRef<HTMLInputElement, Props>(function SqlField(p, ref) {
  const own = useRef<HTMLInputElement | null>(null);
  const [open, setOpen] = useState(false);
  const [sel, setSel] = useState(0);
  const [pos, setPos] = useState(0);

  const { from, word } = wordAt(p.value, pos);
  const items = useMemo<Item[]>(() => {
    if (!open || inString(p.value, pos)) return [];
    const q = word.toLowerCase();
    const cols = p.columns.map((c) => ({ label: c.name, detail: c.type_name.toLowerCase(), kw: false }));
    const kws = q.length < 1 ? [] : p.keywords.filter((k) => k.toLowerCase() !== q).map((k) => ({ label: k, detail: "", kw: true }));
    // começa com o texto (colunas, depois palavras-chave); "contém" só com 2+ letras
    const starts = [...cols, ...kws].filter((x) => x.label.toLowerCase().startsWith(q));
    const has = q.length < 2 ? [] : cols.filter((x) => !x.label.toLowerCase().startsWith(q) && x.label.toLowerCase().includes(q));
    const all = [...starts, ...has];
    // a palavra já completa e única: não precisa sugerir
    if (all.length === 1 && all[0].label.toLowerCase() === q) return [];
    return all.slice(0, 40);
  }, [open, p.value, pos, word, p.columns, p.keywords]);
  const shown = items.length > 0;
  const cur = Math.min(sel, items.length - 1);

  const accept = (it: Item) => {
    const el = own.current;
    const before = p.value.slice(0, from), after = p.value.slice(pos);
    const ins = it.label + (it.kw ? " " : "");
    const v = before + ins + after;
    p.onChange(v);
    setOpen(false);
    const caret = before.length + ins.length;
    requestAnimationFrame(() => { el?.setSelectionRange(caret, caret); setPos(caret); });
  };

  const track = (el: HTMLInputElement) => setPos(el.selectionStart ?? el.value.length);

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.ctrlKey && e.key === " ") { e.preventDefault(); setOpen(true); setSel(0); track(e.currentTarget); return; }
    if (shown) {
      if (e.key === "ArrowDown") { e.preventDefault(); setSel((cur + 1) % items.length); return; }
      if (e.key === "ArrowUp") { e.preventDefault(); setSel((cur - 1 + items.length) % items.length); return; }
      if (e.key === "Tab" || (e.key === "Enter" && word)) { e.preventDefault(); accept(items[cur]); return; }
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); setOpen(false); return; }
    }
    p.onKeyDown?.(e);
  };

  return (
    <span className={"sql-field " + (p.className ? p.className + "-wrap" : "")}>
      <input
        ref={(el) => { own.current = el; if (typeof ref === "function") ref(el); else if (ref) ref.current = el; }}
        className={p.className} value={p.value} spellCheck={false} placeholder={p.placeholder} autoComplete="off"
        onChange={(e) => {
          p.onChange(e.target.value);
          track(e.target);
          // abre ao digitar uma letra; fecha depois de espaço, vírgula, parêntese...
          const c = e.target.value[(e.target.selectionStart ?? 1) - 1];
          setOpen(!!c && /[\w$#@]/.test(c));
          setSel(0);
        }}
        onKeyDown={onKeyDown}
        onKeyUp={(e) => { if (e.key === "ArrowLeft" || e.key === "ArrowRight" || e.key === "Home" || e.key === "End") track(e.currentTarget); }}
        onClick={(e) => track(e.currentTarget)}
        onBlur={() => setOpen(false)}
      />
      {shown && (
        <div className="sql-field-pop" onMouseDown={(e) => e.preventDefault()}>
          {items.map((it, i) => (
            <div key={it.label + i} className={"sfp-item" + (i === cur ? " on" : "")} onMouseEnter={() => setSel(i)} onClick={() => accept(it)}>
              <span className={"sfp-ic" + (it.kw ? " kw" : "")}>{it.kw ? "\uf1de" : "\uf0db"}</span>
              <span className="sfp-name">{it.label}</span>
              <span className="sfp-type">{it.detail}</span>
            </div>
          ))}
        </div>
      )}
    </span>
  );
});

export default SqlField;
