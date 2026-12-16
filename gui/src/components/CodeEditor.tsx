import { useEffect, useRef } from "react";
import { cursors } from "../session";
import { basicSetup } from "codemirror";
import { Decoration, EditorView, keymap, type DecorationSet } from "@codemirror/view";
import { Compartment, EditorState, Prec, StateEffect, StateField } from "@codemirror/state";
import { deleteLine, indentWithTab, toggleComment } from "@codemirror/commands";
import { autocompletion, closeBracketsKeymap, startCompletion, type CompletionSource } from "@codemirror/autocomplete";
import { openSearchPanel, selectNextOccurrence } from "@codemirror/search";
import type { Command, KeyBinding } from "@codemirror/view";
import { ACTIONS, binding, normalize, toCodeMirror, useKeymap } from "../keymap";
import { HighlightStyle, matchBrackets, syntaxHighlighting, syntaxTree } from "@codemirror/language";
import { keywordCompletionSource, sql } from "@codemirror/lang-sql";
import { tags } from "@lezer/highlight";
import type { DriverKind } from "../api";
import { cmDialect } from "../editor/dialects";
import { CompletionEnv, metaCompletion } from "../editor/completion";
import { templateSource } from "../editor/templates";
import { appSearch, searchTheme } from "../editor/searchPanel";
import { lineDiff, setBaseline } from "../editor/lineDiff";
import { recheck, sqlCheck } from "../editor/sqlcheck";

const theme = EditorView.theme(
  {
    "&": { height: "100%", backgroundColor: "var(--bg)", color: "var(--fg)" },
    ".cm-content": { fontFamily: "inherit", caretColor: "var(--fg)" },
    ".cm-scroller": { fontFamily: "inherit", lineHeight: "1.5" },
    ".cm-gutters": { backgroundColor: "var(--panel)", color: "var(--muted)", border: "none", borderRight: "1px solid var(--line)" },
    ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "#ffffff08" },
    "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "#3a4a5e !important" },
    // formato do cursor: Configurações > Aparência (styles.css, html[data-cursor])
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

// cores do SQL: palavras-chave em azul forte (como no DBeaver), textos verdes, números laranja
export const colors = HighlightStyle.define([
  { tag: [tags.keyword, tags.operatorKeyword, tags.controlKeyword, tags.definitionKeyword, tags.modifier], color: "#4f9cf0", fontWeight: "700" },
  { tag: [tags.string, tags.special(tags.string)], color: "#7fc77a" },
  { tag: [tags.number, tags.integer, tags.float], color: "#e5a25a" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#d77ad6", fontWeight: "700" },
  { tag: [tags.lineComment, tags.blockComment, tags.comment], color: "#6f7782", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#c79bf0" },
  { tag: [tags.function(tags.variableName), tags.function(tags.name)], color: "#3fc7c0" },
  { tag: [tags.operator, tags.punctuation, tags.paren, tags.separator], color: "#aab2bd" },
  { tag: tags.special(tags.name), color: "#e8c46a" },
  { tag: tags.labelName, color: "#e8c46a" },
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
  /** Ctrl+clique num nome (tabela, schema.tabela, LIB/ARQ) */
  onCtrlClick?(ref: { schema: string | null; name: string }): void;
  /** seleção vazia ou não (habilita "executar só o selecionado") */
  onSelection?(has: boolean): void;
  /** chave para lembrar o cursor (aba): volta na mesma posição ao reabrir */
  cursorKey?: string;
  /** texto gravado no arquivo: linhas diferentes ganham marca na margem (null = sem marcas) */
  baseline?: string | null;
}

// ---- Ctrl+clique: nome sob o mouse vira link ----
const IDENT = /[\w$#@"`\[\]]/;
/** trecho do identificador (com qualificador . ou /) em volta de pos */
function identAt(doc: string, pos: number): { from: number; to: number } | null {
  const ok = (c: string | undefined) => !!c && (IDENT.test(c) || c === "." || c === "/");
  let a = pos, b = pos;
  while (a > 0 && ok(doc[a - 1])) a--;
  while (b < doc.length && ok(doc[b])) b++;
  // pontas soltas (". " no fim de frase, "/" de divisão)
  while (a < b && (doc[a] === "." || doc[a] === "/")) a++;
  while (b > a && (doc[b - 1] === "." || doc[b - 1] === "/")) b--;
  if (b <= a || !/[A-Za-z_$#@]/.test(doc.slice(a, b))) return null;
  return { from: a, to: b };
}
/** "LIB.TAB", "LIB/TAB", "\"s\".\"t\"", "`s`.`t`", "[s].[t]" -> partes sem aspas */
export function parseRef(s: string): { schema: string | null; name: string } | null {
  const parts = s.split(/[./]/).map((p) => p.replace(/^["`\[]|["`\]]$/g, "")).filter(Boolean);
  if (!parts.length || parts.length > 3) return null;
  const name = parts[parts.length - 1];
  return { schema: parts.length >= 2 ? parts[parts.length - 2] : null, name };
}
// trecho do erro sublinhado em vermelho (some ao editar)
const setErrMark = StateEffect.define<{ from: number; to: number } | null>();
const errField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(d, tr) {
    for (const e of tr.effects) if (e.is(setErrMark)) {
      return e.value && e.value.to > e.value.from ? Decoration.set([Decoration.mark({ class: "cm-err-mark" }).range(e.value.from, e.value.to)]) : Decoration.none;
    }
    return tr.docChanged ? Decoration.none : d;
  },
  provide: (f) => EditorView.decorations.from(f),
});
/** sublinha o trecho do erro e rola até ele (null limpa) */
export function markError(v: EditorView, span: { from: number; to: number } | null) {
  const len = v.state.doc.length;
  const s = span && { from: Math.min(span.from, len), to: Math.min(span.to, len) };
  v.dispatch({ effects: [setErrMark.of(s), ...(s ? [EditorView.scrollIntoView(s.from, { y: "nearest" })] : [])] });
}

/** duplo clique junto de um parêntese/colchete/chave: seleciona o que tem dentro (como no DBeaver) */
export function selectBracketInside(e: MouseEvent, v: EditorView): boolean {
  if (e.detail !== 2 || e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return false;
  const pos = v.posAtCoords({ x: e.clientX, y: e.clientY });
  if (pos == null) return false;
  const st = v.state;
  // bracket no índice i: abre procura para frente, fecha para trás
  const at = (i: number) => {
    const ch = st.sliceDoc(i, i + 1);
    if (i < 0 || !/[()[\]{}]/.test(ch)) return null;
    const m = /[([{]/.test(ch) ? matchBrackets(st, i, 1) : matchBrackets(st, i + 1, -1);
    return m && m.matched && m.end ? m : null;
  };
  // primeiro o caractere sob o ponteiro, depois os vizinhos do ponto clicado
  const c = v.coordsAtPos(pos);
  const under = c && e.clientX < c.left ? pos - 1 : pos;
  const m = at(under) ?? at(pos - 1) ?? at(pos);
  if (!m) return false;
  const a = m.start.from < m.end!.from ? m.start : m.end!;
  const b = a === m.start ? m.end! : m.start;
  e.preventDefault();
  v.dispatch({ selection: { anchor: a.to, head: b.from }, scrollIntoView: true, userEvent: "select.pointer" });
  v.focus();
  return true;
}

/** Ctrl+clique só em nomes: palavra-chave (FROM, JOIN...), texto, número e comentário não abrem tabela */
function isNameAt(st: EditorState, pos: number): boolean {
  const tree = syntaxTree(st);
  const n = [tree.resolveInner(pos, 1), tree.resolveInner(pos, -1)].find((x) => x.from <= pos && x.to >= pos && x.to > x.from);
  return !!n && /^(Identifier|QuotedIdentifier|SpecialVar)$/.test(n.name);
}

const setLink = StateEffect.define<{ from: number; to: number } | null>();
const linkField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(v, tr) {
    v = v.map(tr.changes);
    for (const e of tr.effects) if (e.is(setLink)) v = e.value ? Decoration.set([Decoration.mark({ class: "cm-ctrl-link" }).range(e.value.from, e.value.to)]) : Decoration.none;
    return v;
  },
  provide: (f) => EditorView.decorations.from(f),
});

// comandos do CodeMirror com atalho configurável (Configurações > Atalhos)
const CM_CMDS: Record<string, Command> = {
  "editor.comment": toggleComment,
  "editor.complete": startCompletion,
  "editor.find": openSearchPanel,
  "editor.deleteLine": deleteLine,
  // como o Ctrl+D do VS Code: seleciona a próxima ocorrência e edita todas juntas
  "editor.selectNext": selectNextOccurrence,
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
        selection: (() => {
          const c = p.cursorKey ? cursors.get(p.cursorKey) : undefined;
          return c == null ? undefined : { anchor: Math.min(c, p.value.length) };
        })(),
        extensions: [
          basicSetup,
          appSearch,
          searchTheme,
          lineDiff(),
          sqlCheck(() => cb.current.completion),
          autocompletion({ icons: false, override: [source, keywords, templateSource(() => cb.current.dialect)] }),
          keymap.of([indentWithTab]),
          // Backspace entre um par vazio ('' () ...) apaga os dois, antes de qualquer outro Backspace
          Prec.high(keymap.of(closeBracketsKeymap)),
          keysCmp.current.of(cmKeymap(keys)),
          lang.current.of(langFor(p.dialect)),
          theme,
          syntaxHighlighting(colors),
          linkField,
          errField,
          EditorView.domEventHandlers({
            mousemove: (e, v) => {
              const pos = e.ctrlKey || e.metaKey ? v.posAtCoords({ x: e.clientX, y: e.clientY }) : null;
              const r = pos == null || !cb.current.onCtrlClick || !isNameAt(v.state, pos) ? null : identAt(v.state.doc.toString(), pos);
              const cur = v.state.field(linkField).size ? v.state.field(linkField).iter() : null;
              if ((r?.from ?? -1) !== (cur?.from ?? -1) || (r?.to ?? -1) !== (cur?.to ?? -1)) v.dispatch({ effects: setLink.of(r) });
              return false;
            },
            mouseleave: (_e, v) => { if (v.state.field(linkField).size) v.dispatch({ effects: setLink.of(null) }); return false; },
            keyup: (e, v) => { if (!e.ctrlKey && !e.metaKey && v.state.field(linkField).size) v.dispatch({ effects: setLink.of(null) }); return false; },
            mousedown: (e, v) => {
              if (selectBracketInside(e, v)) return true;
              if (!(e.ctrlKey || e.metaKey) || e.button !== 0 || e.shiftKey || e.altKey || !cb.current.onCtrlClick) return false;
              const pos = v.posAtCoords({ x: e.clientX, y: e.clientY });
              if (pos == null) return false;
              // Ctrl+clique fora de um nome: não abre nada nem cria multicursor
              const r = isNameAt(v.state, pos) ? identAt(v.state.doc.toString(), pos) : null;
              const ref = r && parseRef(v.state.sliceDoc(r.from, r.to));
              if (!ref) { e.preventDefault(); return true; }
              e.preventDefault();
              cb.current.onCtrlClick(ref);
              return true;
            },
          }),
          EditorView.updateListener.of((u) => {
            if (u.docChanged) cb.current.onChange(u.state.doc.toString());
            if (u.selectionSet || u.docChanged) cb.current.onSelection?.(!u.state.selection.main.empty);
            if ((u.selectionSet || u.docChanged) && cb.current.cursorKey) cursors.set(cb.current.cursorKey, u.state.selection.main.head);
          }),
        ],
      }),
    });
    p.handle.view = view;
    view.focus();
    // cursor restaurado: rola até ele
    if (p.cursorKey && cursors.has(p.cursorKey)) view.dispatch({ effects: EditorView.scrollIntoView(view.state.selection.main.head, { y: "center" }) });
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

  // conectou/desconectou ou trocou de conexão: verifica de novo com os metadados
  useEffect(() => {
    recheck(p.handle.view);
  }, [p.completion.connId, p.completion.connected, p.handle]);

  // marcas de linha modificada: referência = último texto gravado
  useEffect(() => {
    p.handle.view?.dispatch({ effects: setBaseline.of(p.baseline ?? null) });
  }, [p.baseline, p.handle]);

  return <div className="code" ref={host} />;
}
