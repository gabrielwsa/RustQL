// Painel do Ctrl+F do editor SQL: mesma função do painel do CodeMirror, com a cara do app
// (campo com contador, opções como ícones, substituir recolhível, ícones Nerd Font).
import { EditorView, type Panel, type ViewUpdate } from "@codemirror/view";
import {
  closeSearchPanel, findNext, findPrevious, getSearchQuery, replaceAll, replaceNext, search,
  SearchQuery, selectMatches, setSearchQuery,
} from "@codemirror/search";
import { t } from "../i18n";

const MAX_COUNT = 9999;

function el<K extends keyof HTMLElementTagNameMap>(tag: K, cls: string, attrs: Record<string, string> = {}): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  e.className = cls;
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  return e;
}

function iconBtn(icon: string, title: string, onClick: () => void, cls = ""): HTMLButtonElement {
  const b = el("button", "sp-btn " + cls, { type: "button", title, "aria-label": title });
  b.textContent = icon;
  // não tira o foco do campo
  b.onmousedown = (e) => e.preventDefault();
  b.onclick = onClick;
  return b;
}

class SearchPanel implements Panel {
  dom: HTMLElement;
  // em cima, flutuando no canto direito do editor (searchTheme)
  top = true;
  private find: HTMLInputElement;
  private repl: HTMLInputElement;
  private count: HTMLElement;
  private replRow: HTMLElement;
  private toggle: HTMLButtonElement;
  private opts: { caseSensitive: HTMLButtonElement; wholeWord: HTMLButtonElement; regexp: HTMLButtonElement };
  private query: SearchQuery;

  constructor(private view: EditorView) {
    this.query = getSearchQuery(view.state);
    this.dom = el("div", "sp");
    this.dom.onkeydown = (e) => this.keydown(e);

    // linha de busca
    const row = el("div", "sp-row");
    this.toggle = iconBtn("\uf054", t.spReplaceToggle, () => this.showReplace(!!this.replRow.hidden), "sp-tg");
    const box = el("div", "sp-box");
    this.find = el("input", "sp-in", { placeholder: t.spFind, "main-field": "true", spellcheck: "false", "aria-label": t.spFind });
    this.find.value = this.query.search;
    this.find.oninput = () => this.commit();
    this.count = el("span", "sp-count");
    this.opts = {
      caseSensitive: iconBtn("Aa", t.spCase, () => this.flip("caseSensitive"), "sp-opt"),
      wholeWord: iconBtn("ab", t.spWord, () => this.flip("wholeWord"), "sp-opt sp-word"),
      regexp: iconBtn(".*", t.spRegex, () => this.flip("regexp"), "sp-opt"),
    };
    box.append(this.find, this.count, this.opts.caseSensitive, this.opts.wholeWord, this.opts.regexp);
    row.append(
      this.toggle, box,
      iconBtn("\uf062", t.spPrev + " (Shift+Enter)", () => findPrevious(this.view)),
      iconBtn("\uf063", t.spNext + " (Enter)", () => findNext(this.view)),
      iconBtn("\uf245", t.spAll + " (Alt+Enter)", () => selectMatches(this.view)),
      el("span", "sp-gap"),
      iconBtn("\uf00d", t.spClose + " (Esc)", () => closeSearchPanel(this.view), "sp-close"),
    );

    // linha de substituir (recolhida até abrir pela seta ou Ctrl+H)
    this.replRow = el("div", "sp-row sp-repl");
    const rbox = el("div", "sp-box");
    this.repl = el("input", "sp-in", { placeholder: t.spReplace, spellcheck: "false", "aria-label": t.spReplace });
    this.repl.value = this.query.replace;
    this.repl.oninput = () => this.commit();
    rbox.append(this.repl);
    const one = el("button", "sp-txt", { type: "button" });
    one.textContent = t.spReplaceOne;
    one.onclick = () => replaceNext(this.view);
    const all = el("button", "sp-txt", { type: "button" });
    all.textContent = t.spReplaceAll;
    all.onclick = () => replaceAll(this.view);
    this.replRow.append(el("span", "sp-tg-pad"), rbox, one, all);
    this.replRow.hidden = !this.query.replace;

    this.dom.append(row, this.replRow);
    this.sync();
  }

  mount() {
    this.find.select();
  }

  update(u: ViewUpdate) {
    const q = getSearchQuery(u.state);
    if (!q.eq(this.query)) {
      this.query = q;
      if (this.find.value !== q.search) this.find.value = q.search;
      if (this.repl.value !== q.replace) this.repl.value = q.replace;
      this.sync();
    } else if (u.docChanged || u.selectionSet) {
      this.updateCount();
    }
  }

  private showReplace(on: boolean) {
    this.replRow.hidden = !on;
    this.toggle.textContent = on ? "\uf078" : "\uf054";
    this.toggle.classList.toggle("on", on);
    (on ? this.repl : this.find).focus();
  }

  private flip(k: "caseSensitive" | "wholeWord" | "regexp") {
    const q = this.query;
    this.view.dispatch({ effects: setSearchQuery.of(new SearchQuery({ ...this.spec(q), [k]: !q[k] })) });
  }

  private spec(q: SearchQuery) {
    return { search: q.search, replace: q.replace, caseSensitive: q.caseSensitive, regexp: q.regexp, wholeWord: q.wholeWord, literal: q.literal };
  }

  private commit() {
    const q = new SearchQuery({ ...this.spec(this.query), search: this.find.value, replace: this.repl.value });
    if (!q.eq(this.query)) {
      this.query = q;
      this.view.dispatch({ effects: setSearchQuery.of(q) });
      this.updateCount();
    }
  }

  private sync() {
    for (const k of ["caseSensitive", "wholeWord", "regexp"] as const) this.opts[k].classList.toggle("on", this.query[k]);
    this.toggle.textContent = this.replRow.hidden ? "\uf054" : "\uf078";
    this.updateCount();
  }

  /** "3 de 12" (posição da seleção entre os resultados) */
  private updateCount() {
    const q = this.query;
    this.find.classList.remove("bad");
    if (!q.search) { this.count.textContent = ""; return; }
    if (!q.valid) { this.count.textContent = t.spBadRegex; this.find.classList.add("bad"); return; }
    const sel = this.view.state.selection.main;
    const cur = q.getCursor(this.view.state);
    let n = 0, at = 0;
    for (let r = cur.next(); !r.done; r = cur.next()) {
      n++;
      if (!at && r.value.from === sel.from && r.value.to === sel.to) at = n;
      if (n > MAX_COUNT) break;
    }
    const total = n > MAX_COUNT ? `${MAX_COUNT}+` : String(n);
    this.count.textContent = n === 0 ? t.spNone : at ? t.spOf.replace("{0}", String(at)).replace("{1}", total) : total;
    this.find.classList.toggle("bad", n === 0);
  }

  private keydown(e: KeyboardEvent) {
    const inFind = e.target === this.find, inRepl = e.target === this.repl;
    if (e.key === "Escape") { e.preventDefault(); closeSearchPanel(this.view); return; }
    if (e.key === "Enter" && inFind) {
      e.preventDefault();
      if (e.altKey) selectMatches(this.view);
      else if (e.shiftKey) findPrevious(this.view);
      else findNext(this.view);
      return;
    }
    if (e.key === "Enter" && inRepl) {
      e.preventDefault();
      if (e.ctrlKey || e.metaKey) replaceAll(this.view);
      else replaceNext(this.view);
      return;
    }
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "h") { e.preventDefault(); this.showReplace(!!this.replRow.hidden); }
  }
}

/** Extensão de busca com o painel do app. */
export const appSearch = search({ createPanel: (view) => new SearchPanel(view) });

/** CSS do painel (no tema do editor) */
export const searchTheme = EditorView.theme({
  // popup solto sobre o texto, no canto de cima à direita (não empurra o editor)
  ".cm-panels-top:has(.sp)": {
    position: "absolute !important", top: "6px !important", right: "22px", left: "auto !important",
    border: "none !important", background: "transparent !important", zIndex: "20",
  },
  ".sp": {
    padding: "6px 6px 6px 4px", display: "flex", flexDirection: "column", gap: "4px", fontSize: "calc(var(--ui-font, 14px) - 1px)",
    background: "var(--panel)", border: "1px solid var(--line)", borderRadius: "var(--radius, 4px)",
    boxShadow: "0 4px 16px #00000066",
  },
  ".sp-row": { display: "flex", alignItems: "center", gap: "4px" },
  ".sp-row[hidden]": { display: "none" },
  ".sp-gap": { width: "2px" },
  ".sp-tg-pad": { width: "24px", flex: "none" },
  ".sp-box": {
    display: "flex", alignItems: "center", width: "300px", height: "26px",
    border: "1px solid var(--line)", borderRadius: "var(--radius-sm, 3px)", background: "var(--bg)", padding: "0 2px 0 0",
  },
  ".sp-box:focus-within": { borderColor: "var(--accent)" },
  ".sp-in": {
    flex: "1", minWidth: "0", height: "100% !important", border: "none !important", outline: "none !important",
    background: "transparent !important", boxShadow: "none !important", color: "var(--fg)", font: "inherit", padding: "0 8px !important",
  },
  ".sp-in.bad": { color: "var(--err)" },
  ".sp-count": { color: "var(--muted)", padding: "0 6px", whiteSpace: "nowrap", fontSize: "calc(var(--ui-font, 14px) - 2px)" },
  ".sp-btn": {
    height: "24px", minWidth: "24px", padding: "0 5px", border: "1px solid transparent", borderRadius: "var(--radius-sm, 3px)",
    background: "transparent", color: "var(--muted)", font: "inherit", cursor: "pointer", flex: "none",
  },
  ".sp-btn:hover": { background: "#ffffff10", color: "var(--fg)" },
  ".sp-opt": { height: "20px", minWidth: "22px", padding: "0 3px", fontSize: "calc(var(--ui-font, 14px) - 2px)" },
  ".sp-word": { textDecoration: "underline", textUnderlineOffset: "2px" },
  ".sp-btn.on": { color: "var(--fg)", borderColor: "var(--accent)", background: "color-mix(in srgb, var(--accent) 22%, transparent)" },
  ".sp-tg": { fontSize: "calc(var(--ui-font, 14px) - 3px)" },
  ".sp-txt": {
    height: "26px", padding: "0 10px", border: "1px solid var(--line)", borderRadius: "var(--radius-sm, 3px)",
    background: "var(--panel)", color: "var(--fg)", font: "inherit", cursor: "pointer",
  },
  ".sp-txt:hover": { borderColor: "var(--accent)" },
  ".cm-searchMatch": { backgroundColor: "#e5a25a33", outline: "1px solid #e5a25a66" },
  ".cm-searchMatch-selected": { backgroundColor: "#e5a25a77" },
});
