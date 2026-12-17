import { useEffect, useRef } from "react";
import { Annotation, Compartment, EditorState } from "@codemirror/state";
import { EditorView, keymap, lineNumbers, highlightActiveLine, drawSelection } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { bracketMatching, foldGutter, HighlightStyle, indentOnInput, syntaxHighlighting } from "@codemirror/language";
import { closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete";
import { searchKeymap } from "@codemirror/search";
import { json } from "@codemirror/lang-json";
import { html } from "@codemirror/lang-html";
import { xml } from "@codemirror/lang-xml";
import { tags } from "@lezer/highlight";

export type ValueLang = "json" | "html" | "xml" | "text";

// acima disso não colore (CLOB de vários MB fica lento)
const MAX_PARSE = 1_000_000;
// texto trocado pelo componente (não pelo usuário)
const external = Annotation.define<boolean>();

const theme = EditorView.theme(
  {
    "&": { height: "100%", backgroundColor: "transparent", color: "var(--fg)" },
    "&.cm-focused": { outline: "none" },
    ".cm-content": { fontFamily: "inherit", caretColor: "var(--fg)" },
    ".cm-scroller": { fontFamily: "inherit", lineHeight: "1.45" },
    ".cm-gutters": { backgroundColor: "transparent", color: "var(--muted)", border: "none", borderRight: "1px solid var(--line)" },
    ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "#ffffff08" },
    "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "#3a4a5e !important" },
    ".cm-matchingBracket": { backgroundColor: "#ffffff18", outline: "1px solid var(--line)" },
    ".cm-panels": { backgroundColor: "var(--panel)", color: "var(--fg)" },
  },
  { dark: true },
);

// mesmas cores do JSON do painel (grid.css .j-*), mais tags/atributos de HTML/XML
const colors = HighlightStyle.define([
  { tag: [tags.propertyName], color: "#8fb4d8" },
  { tag: [tags.string, tags.attributeValue], color: "#98c379" },
  { tag: [tags.number], color: "#d19a66" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#c678dd" },
  { tag: [tags.tagName], color: "#8fb4d8", fontWeight: "700" },
  { tag: [tags.attributeName], color: "#d19a66" },
  { tag: [tags.comment, tags.blockComment], color: "#6f7782", fontStyle: "italic" },
  { tag: [tags.angleBracket, tags.punctuation, tags.bracket], color: "#8a929c" },
  { tag: [tags.keyword, tags.processingInstruction, tags.documentMeta], color: "#3fc7c0" },
]);

const langExt = (l: ValueLang, size: number) =>
  size > MAX_PARSE ? [] : l === "json" ? json() : l === "html" ? html() : l === "xml" ? xml() : [];

interface Props {
  text: string;
  /** muda com a célula: recomeça o documento */
  docKey: string;
  lang: ValueLang;
  wrap: boolean;
  onChange(text: string): void;
  onCommit(): void;
  onCancel(): void;
  onBlur?(): void;
}

/** Editor de valor (JSON/HTML/XML/texto) do painel de valor */
export default function ValueEditor(p: Props) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const cb = useRef(p);
  cb.current = p;
  const langC = useRef(new Compartment()), wrapC = useRef(new Compartment());

  const make = (text: string) => EditorState.create({
    doc: text,
    extensions: [
      lineNumbers(), foldGutter(), drawSelection(), highlightActiveLine(), history(), indentOnInput(),
      bracketMatching(), closeBrackets(), syntaxHighlighting(colors), theme,
      langC.current.of(langExt(cb.current.lang, text.length)),
      wrapC.current.of(cb.current.wrap ? EditorView.lineWrapping : []),
      keymap.of([
        { key: "Mod-Enter", run: () => { cb.current.onCommit(); return true; } },
        { key: "Escape", run: () => { cb.current.onCancel(); return true; } },
        ...closeBracketsKeymap, ...searchKeymap, ...historyKeymap, ...defaultKeymap, indentWithTab,
      ]),
      EditorView.updateListener.of((u) => {
        // troca vinda de fora (Esc, valor gravado) não é edição
        if (u.docChanged && !u.transactions.some((tr) => tr.annotation(external))) cb.current.onChange(u.state.doc.toString());
      }),
      EditorView.domEventHandlers({ blur: () => { cb.current.onBlur?.(); } }),
    ],
  });

  useEffect(() => {
    const v = new EditorView({ parent: host.current!, state: make(p.text) });
    view.current = v;
    return () => { v.destroy(); view.current = null; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // outra célula: documento novo (sem o desfazer da anterior)
  const first = useRef(true);
  useEffect(() => {
    if (first.current) { first.current = false; return; }
    view.current?.setState(make(p.text));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.docKey]);

  // texto trocado por fora na mesma célula (Esc, valor gravado)
  useEffect(() => {
    const v = view.current;
    if (v && v.state.doc.toString() !== p.text) v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: p.text }, annotations: external.of(true) });
  }, [p.text]);
  useEffect(() => { view.current?.dispatch({ effects: langC.current.reconfigure(langExt(p.lang, p.text.length)) }); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [p.lang]);
  useEffect(() => { view.current?.dispatch({ effects: wrapC.current.reconfigure(p.wrap ? EditorView.lineWrapping : []) }); }, [p.wrap]);

  return <div className="vp-cm" ref={host} />;
}
