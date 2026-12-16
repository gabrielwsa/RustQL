import { forwardRef, useEffect, useImperativeHandle, useRef } from "react";
import { EditorState, Prec } from "@codemirror/state";
import { EditorView, drawSelection, keymap, placeholder as cmPlaceholder } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, redo } from "@codemirror/commands";
import { bracketMatching, syntaxHighlighting } from "@codemirror/language";
import { acceptCompletion, autocompletion, closeBrackets, closeBracketsKeymap, completionStatus, selectedCompletion, type Completion, type CompletionContext } from "@codemirror/autocomplete";
import { sql } from "@codemirror/lang-sql";
import type { DriverKind } from "../api";
import { cmDialect } from "../editor/dialects";
import { inOrder } from "../editor/completion";
import { colors, selectBracketInside } from "./CodeEditor";

// WHERE / ORDER BY da aba de dados: uma linha de SQL com o mesmo editor do editor SQL
// (cores, parênteses, desfazer/refazer, duplo clique no parêntese seleciona o de dentro)
// e autocompletar das colunas da tabela + palavras-chave.

export interface FieldCol { name: string; type_name: string }
export interface SqlFieldHandle { focus(): void }

interface Props {
  className?: string;
  value: string;
  placeholder?: string;
  columns: FieldCol[];
  keywords: string[];
  dialect?: DriverKind | null;
  onChange(v: string): void;
  /** Enter e Esc que a lista de sugestões não usou (aplicar / limpar) */
  onKeyDown?(e: { key: string; preventDefault(): void }): void;
}

const theme = EditorView.theme({
  "&": { backgroundColor: "transparent", color: "var(--fg)", flex: "1", minWidth: "0" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "inherit", lineHeight: "1.4", overflow: "hidden" },
  ".cm-content": { padding: "3px 0", caretColor: "var(--fg)" },
  ".cm-line": { padding: "0 24px 0 8px" }, // folga à direita: o cursor no fim não cola na borda
  ".cm-placeholder": { color: "var(--muted)" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "#3a4a5e !important" },
  // formato do cursor: Configurações > Aparência (styles.css, html[data-cursor])
  "&:not(.cm-focused) .cm-cursor": { display: "none" },
  ".cm-matchingBracket": { backgroundColor: "#ffffff18", outline: "1px solid var(--line)" },
  ".cm-tooltip": { backgroundColor: "var(--panel)", border: "1px solid var(--accent)" },
  ".cm-tooltip-autocomplete ul li[aria-selected]": { backgroundColor: "var(--sel)", color: "var(--fg)" },
  ".cm-tooltip-autocomplete ul li": { fontFamily: "inherit" },
  ".cm-completionDetail": { color: "var(--muted)", fontStyle: "normal", marginLeft: "1.5em" },
  ".cm-completionMatchedText": { textDecoration: "none", color: "var(--accent)" },
}, { dark: true });

/** uma linha só: quebras de linha coladas viram espaço */
const oneLine = EditorState.transactionFilter.of((tr) => {
  if (!tr.docChanged || tr.newDoc.lines === 1) return tr;
  // troca só as quebras (não o texto todo), para o cursor ficar depois do que foi colado
  const changes = [...tr.newDoc.toString().matchAll(/\s*\n\s*/g)].map((m) => ({ from: m.index, to: m.index + m[0].length, insert: " " }));
  return [tr, { changes, sequential: true }];
});

const SqlField = forwardRef<SqlFieldHandle, Props>(function SqlField(p, ref) {
  const host = useRef<HTMLSpanElement>(null);
  const view = useRef<EditorView | null>(null);
  const cb = useRef(p);
  cb.current = p;

  // foca com o cursor no fim do texto (Ctrl+L continua de onde parou de digitar)
  useImperativeHandle(ref, () => ({
    focus: () => {
      const v = view.current;
      if (!v) return;
      v.dispatch({ selection: { anchor: v.state.doc.length }, scrollIntoView: true });
      v.focus();
    },
  }), []);

  useEffect(() => {
    const source = (cx: CompletionContext) => {
      const w = cx.matchBefore(/[\w$#@]*/);
      if (!w || (w.from === w.to && !cx.explicit)) return null;
      // dentro de '...': não sugere
      if (((cx.state.sliceDoc(0, w.from).match(/'/g)?.length ?? 0) % 2) === 1) return null;
      const opts: Completion[] = [
        ...cb.current.columns.map((c) => ({ label: c.name, type: "property", detail: c.type_name.toLowerCase(), boost: 2 })),
        ...cb.current.keywords.map((k) => ({ label: k, type: "keyword", apply: k + " " })),
      ];
      // colunas na ordem da tabela (o CodeMirror poria as de nome curto antes)
      return inOrder(w.from, w.text, opts);
    };
    const send = (key: string) => (v: EditorView) => {
      if (completionStatus(v.state)) {
        // Enter com a palavra já completa ("desc" e a sugestão DESC): aceita e aplica de uma vez
        const sel = selectedCompletion(v.state);
        const word = v.state.sliceDoc(v.state.wordAt(v.state.selection.main.head)?.from ?? 0, v.state.selection.main.head);
        if (key !== "Enter" || !sel || !word || sel.label.toLowerCase() !== word.toLowerCase()) return false; // a lista usa a tecla
        acceptCompletion(v);
      }
      let prevented = false;
      cb.current.onKeyDown?.({ key, preventDefault: () => { prevented = true; } });
      return prevented || key === "Enter"; // Enter nunca quebra a linha
    };
    const v = new EditorView({
      parent: host.current!,
      state: EditorState.create({
        doc: p.value,
        extensions: [
          oneLine,
          history(),
          drawSelection(),
          closeBrackets(),
          bracketMatching(),
          sql({ dialect: cmDialect(p.dialect ?? null), upperCaseKeywords: true }),
          syntaxHighlighting(colors),
          autocompletion({ icons: false, override: [source] }),
          Prec.high(keymap.of([{ key: "Enter", run: send("Enter") }, { key: "Escape", run: send("Escape") }, { key: "Mod-y", run: redo }])),
          // Backspace entre um par vazio ('' () ...) apaga os dois
          keymap.of([...closeBracketsKeymap, ...historyKeymap, ...defaultKeymap]),
          cmPlaceholder(p.placeholder ?? ""),
          theme,
          EditorView.domEventHandlers({
            mousedown: (e, vv) => selectBracketInside(e, vv),
            // Ctrl+Z/Ctrl+Y do campo não sobem para o grid
            keydown: (e) => { if ((e.ctrlKey || e.metaKey) && /^[zy]$/i.test(e.key)) e.stopPropagation(); return false; },
          }),
          // cursor sempre visível com folga (o cursor é um bloco de 1ch)
          EditorView.updateListener.of((u) => {
            if (u.docChanged) cb.current.onChange(u.state.doc.toString());
            // autocompletar no fim de uma linha longa: leva a rolagem até o cursor
            if (u.docChanged || u.selectionSet) {
              const vv = u.view;
              requestAnimationFrame(() => {
                if (view.current !== vv) return;
                // o scroller é overflow:hidden (sem barra): o scrollIntoView do CM não o move
                const at = vv.coordsAtPos(vv.state.selection.main.head);
                if (!at) return;
                const sc = vv.scrollDOM, box = sc.getBoundingClientRect();
                if (at.right + 24 > box.right) sc.scrollLeft += at.right + 24 - box.right;
                else if (at.left - 16 < box.left) sc.scrollLeft -= box.left - (at.left - 16);
              });
            }
          }),
        ],
      }),
    });
    view.current = v;
    return () => { v.destroy(); view.current = null; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // valor trocado de fora (limpar, filtro do grid): entra no editor (e no desfazer)
  useEffect(() => {
    const v = view.current;
    if (v && v.state.doc.toString() !== p.value) {
      v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: p.value }, selection: { anchor: p.value.length } });
    }
  }, [p.value]);

  return <span ref={host} className={"sql-field sql-line " + (p.className ? p.className + "-wrap" : "")} />;
});

export default SqlField;
