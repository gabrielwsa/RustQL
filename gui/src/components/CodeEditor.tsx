import { useEffect, useRef } from "react";
import { basicSetup } from "codemirror";
import { EditorView, keymap } from "@codemirror/view";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import { deleteLine, indentWithTab, toggleComment } from "@codemirror/commands";
import { autocompletion, startCompletion, type CompletionSource } from "@codemirror/autocomplete";
import { openSearchPanel } from "@codemirror/search";
import type { Command, KeyBinding } from "@codemirror/view";
import { ACTIONS, binding, normalize, toCodeMirror, useKeymap } from "../keymap";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { keywordCompletionSource, sql } from "@codemirror/lang-sql";
import { tags } from "@lezer/highlight";
import type { DriverKind } from "../api";
import { cmDialect } from "../editor/dialects";
import { CompletionEnv, metaCompletion } from "../editor/completion";
import { templateSource } from "../editor/templates";

const theme = EditorView.theme(
  {
    "&": { height: "100%", backgroundColor: "var(--bg)", color: "var(--fg)" },
    ".cm-content": { fontFamily: "inherit", caretColor: "var(--fg)" },
    ".cm-scroller": { fontFamily: "inherit", lineHeight: "1.5" },
    ".cm-gutters": { backgroundColor: "var(--panel)", color: "var(--muted)", border: "none", borderRight: "1px solid var(--line)" },
    ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "#ffffff08" },
    "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "#3a4a5e !important" },
    ".cm-cursor": { borderLeftColor: "var(--fg)" },
    ".cm-tooltip": { backgroundColor: "var(--panel)", border: "1px solid var(--line)" },
    ".cm-tooltip-autocomplete ul li[aria-selected]": { backgroundColor: "var(--sel)", color: "var(--fg)" },
    ".cm-tooltip-autocomplete ul li": { fontFamily: "inherit" },
    ".cm-completionDetail": { color: "var(--muted)", fontStyle: "normal", marginLeft: "1.5em" },
    ".cm-completionMatchedText": { textDecoration: "none", color: "var(--accent)" },
    ".cm-matchingBracket": { backgroundColor: "#ffffff18", outline: "1px solid var(--line)" },
    ".cm-panels": { backgroundColor: "var(--panel)", color: "var(--fg)" },
  },
  { dark: true },
);

const colors = HighlightStyle.define([
  { tag: tags.keyword, color: "#8fb4d8" },
  { tag: [tags.string, tags.special(tags.string)], color: "#a8c79a" },
  { tag: [tags.number, tags.bool, tags.null], color: "#d7a96b" },
  { tag: tags.comment, color: "#6b717b", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#c09ad8" },
  { tag: tags.operator, color: "#b0b4bb" },
  { tag: tags.special(tags.name), color: "#d4d7dd" },
]);

export interface EditorHandle {
  view: EditorView | null;
}

interface Props {
  value: string;
  dialect: DriverKind | null;
  /** conexão atual para o autocompletar com metadados */
  completion: CompletionEnv;
  onChange(s: string): void;
  handle: EditorHandle;
}

// comandos do CodeMirror com atalho configurável (Configurações > Atalhos)
const CM_CMDS: Record<string, Command> = {
  "editor.comment": toggleComment,
  "editor.complete": startCompletion,
  "editor.find": openSearchPanel,
  "editor.deleteLine": deleteLine,
};

function cmKeymap(keys: Record<string, string>) {
  const out: KeyBinding[] = [];
  const used = new Set<string>();
  for (const [id, run] of Object.entries(CM_CMDS)) {
    const k = toCodeMirror(binding(id, keys));
    if (k) { out.push({ key: k, run, preventDefault: true }); used.add(k); }
  }
  // atalho padrão trocado: o do basicSetup deixa de valer
  for (const a of ACTIONS.filter((x) => x.cm)) {
    const def = toCodeMirror(a.def);
    if (def && !used.has(def) && binding(a.id, keys) !== normalize(a.def)) out.push({ key: def, run: () => true });
  }
  return Prec.highest(keymap.of(out));
}

const langFor = (d: DriverKind | null) => sql({ dialect: cmDialect(d), upperCaseKeywords: true });

export default function CodeEditor(p: Props) {
  const host = useRef<HTMLDivElement>(null);
  const cb = useRef(p);
  cb.current = p;
  const lang = useRef(new Compartment());
  const keysCmp = useRef(new Compartment());
  const keys = useKeymap();

  useEffect(() => {
    const source = metaCompletion(() => cb.current.completion);
    // palavras-chave só fora de `tabela.` / `LIB/`: depois do qualificador vêm só nomes
    const kwCache = new Map<string, CompletionSource>();
    const keywords: CompletionSource = (cx) => {
      const w = cx.matchBefore(/[\w$#@]*/);
      const prev = cx.state.sliceDoc(Math.max(0, (w?.from ?? cx.pos) - 1), w?.from ?? cx.pos);
      if (prev === "." || prev === "/") return null;
      const k = String(cb.current.dialect);
      if (!kwCache.has(k)) kwCache.set(k, keywordCompletionSource(cmDialect(cb.current.dialect), true));
      return kwCache.get(k)!(cx);
    };
    const view = new EditorView({
      parent: host.current!,
      state: EditorState.create({
        doc: p.value,
        extensions: [
          basicSetup,
          autocompletion({ icons: false, override: [source, keywords, templateSource(() => cb.current.dialect)] }),
          keymap.of([indentWithTab]),
          keysCmp.current.of(cmKeymap(keys)),
          lang.current.of(langFor(p.dialect)),
          theme,
          syntaxHighlighting(colors),
          EditorView.updateListener.of((u) => {
            if (u.docChanged) cb.current.onChange(u.state.doc.toString());
          }),
        ],
      }),
    });
    p.handle.view = view;
    view.focus();
    return () => { view.destroy(); p.handle.view = null; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // troca de conexão muda o dialeto
  useEffect(() => {
    p.handle.view?.dispatch({ effects: lang.current.reconfigure(langFor(p.dialect)) });
  }, [p.dialect, p.handle]);

  // atalhos mudaram nas configurações
  useEffect(() => {
    p.handle.view?.dispatch({ effects: keysCmp.current.reconfigure(cmKeymap(keys)) });
  }, [keys, p.handle]);

  // texto trocado por fora (abrir DDL, abrir arquivo, etc.)
  useEffect(() => {
    const v = p.handle.view;
    if (v && v.state.doc.toString() !== p.value) {
      v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: p.value } });
    }
  }, [p.value, p.handle]);

  return <div className="code" ref={host} />;
}
