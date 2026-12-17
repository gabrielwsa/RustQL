import { MutableRefObject, useEffect, useMemo, useRef, useState } from "react";
import Select from "./Select";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import type { Value } from "../api";
import { b64ToBytes, plain } from "../grid/format";
import { t } from "../i18n";
import ValueEditor, { type ValueLang } from "./ValueEditor";

const MAX_BYTES = 64 * 1024;
const VP_DEFAULT = 380, VP_MIN = 220;

/** dump hex com offset e ASCII, 16 bytes por linha */
export function hexDump(bytes: Uint8Array): string {
  const lines: string[] = [];
  for (let o = 0; o < bytes.length; o += 16) {
    const chunk = bytes.subarray(o, o + 16);
    const hex = [...chunk].map((b) => b.toString(16).padStart(2, "0")).join(" ");
    const asc = [...chunk].map((b) => (b >= 32 && b < 127 ? String.fromCharCode(b) : ".")).join("");
    lines.push(`${o.toString(16).padStart(8, "0")}  ${hex.padEnd(47)}  ${asc}`);
  }
  return lines.join("\n");
}

/** texto JSON (objeto/array) formatado, senão null */
function prettyJson(s: string): string | null {
  const x = s.trim();
  if (!(x.startsWith("{") || x.startsWith("["))) return null;
  try { return JSON.stringify(JSON.parse(x), null, 2); } catch { return null; }
}

/**
 * JSON válido numa linha só, tirando só os espaços fora das strings (não re-serializa:
 * números grandes e 1.0 ficam como estão). Inválido: null.
 */
export function compactJson(s: string): string | null {
  try { JSON.parse(s); } catch { return null; }
  let out = "";
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (c === '"') {
      let j = i + 1;
      while (j < s.length && s[j] !== '"') j += s[j] === "\\" ? 2 : 1;
      out += s.slice(i, j + 1); i = j; continue;
    }
    if (!/\s/.test(c)) out += c;
  }
  return out;
}

/** Indenta JSON sem validar: funciona com texto cortado ou inválido (ex.: LONG VARCHAR truncado). */
export function looseJson(s: string): string {
  let out = "", ind = 0, i = 0;
  const nl = () => "\n" + "  ".repeat(Math.max(0, ind));
  while (i < s.length) {
    const c = s[i];
    if (c === '"') {
      // string inteira (com escapes), mesmo sem aspas de fechamento
      let j = i + 1;
      while (j < s.length && s[j] !== '"') j += s[j] === "\\" ? 2 : 1;
      out += s.slice(i, j + 1); i = j + 1; continue;
    }
    if (c === "{" || c === "[") {
      // vazio fica junto: {} []
      let k = i + 1; while (k < s.length && /\s/.test(s[k])) k++;
      if (s[k] === (c === "{" ? "}" : "]")) { out += c + s[k]; i = k + 1; continue; }
      ind++; out += c + nl();
    } else if (c === "}" || c === "]") { ind--; out += nl() + c; }
    else if (c === ",") out += "," + nl();
    else if (c === ":") out += ": ";
    else if (!/\s/.test(c)) out += c;
    i++;
  }
  return out;
}

/** XML/HTML com uma tag por linha, indentado */
export function prettyXml(s: string): string {
  const parts = s.replace(/>\s*</g, "><").split(/(?=<)|(?<=>)/).filter((p) => p.trim());
  let ind = 0;
  const out: string[] = [];
  for (const p of parts) {
    const close = /^<\//.test(p), open = /^<[^!?/][^>]*[^/]>$|^<[^!?/]>$/.test(p);
    if (close) ind = Math.max(0, ind - 1);
    out.push("  ".repeat(ind) + p.trim());
    if (open) ind++;
  }
  // junta "<a>", "texto", "</a>" em uma linha
  const res: string[] = [];
  for (let k = 0; k < out.length; k++) {
    const a = out[k], b = out[k + 1], c = out[k + 2];
    if (b !== undefined && c !== undefined && /^\s*<[^/!?][^>]*[^/]?>$/.test(a) && !b.trim().startsWith("<") && /^\s*<\//.test(c)) {
      res.push(a + b.trim() + c.trim()); k += 2;
    } else res.push(a);
  }
  return res.join("\n");
}

export type VpFormat = "auto" | "text" | "json" | "xml" | "html";

/** tem tags de HTML (fragmento de e-mail, <br>, <p>...) e não é declaração XML */
export function looksHtml(s: string): boolean {
  const x = s.trim();
  return !x.startsWith("<?xml") && /<\/?(html|body|div|p|table|tr|td|th|span|br|hr|a|ul|ol|li|b|i|u|strong|em|img|h[1-6]|font|center|style|small|pre|blockquote)\b[^>]*>/i.test(x);
}

/**
 * HTML do valor para o iframe: documento inerte (DOMParser não roda nada), sem script, meta,
 * base, link, frames, objetos e atributos on*; CSP sem rede. O iframe ainda vai com sandbox="".
 */
export function safeHtml(s: string): string {
  const doc = new DOMParser().parseFromString(s, "text/html");
  doc.querySelectorAll("script,noscript,meta,base,link,iframe,frame,frameset,object,embed,applet,form,template").forEach((n) => n.remove());
  doc.querySelectorAll("*").forEach((el) => {
    for (const a of [...el.attributes]) {
      const v = a.value.trim().toLowerCase();
      if (a.name.startsWith("on") || ((a.name === "href" || a.name === "src" || a.name === "action" || a.name === "srcset") && !v.startsWith("data:image/") && !v.startsWith("#"))) {
        el.removeAttribute(a.name);
      }
    }
  });
  const csp = doc.createElement("meta");
  csp.httpEquiv = "Content-Security-Policy";
  csp.content = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:";
  doc.head.prepend(csp);
  return "<!doctype html>" + doc.documentElement.outerHTML;
}

/** JSON formatado em spans coloridos (chave, texto, número, true/false/null) */
function jsonSpans(src: string) {
  const out: React.ReactNode[] = [];
  const re = /("(?:\\.|[^"\\])*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b|([{}[\],])/g;
  let last = 0, k = 0, m: RegExpExecArray | null;
  while ((m = re.exec(src))) {
    if (m.index > last) out.push(src.slice(last, m.index));
    if (m[1]) {
      out.push(<span key={k++} className={m[2] ? "j-key" : "j-str"}>{m[1]}</span>);
      if (m[2]) out.push(<span key={k++} className="j-pun">{m[2]}</span>);
    } else if (m[3]) out.push(<span key={k++} className="j-num">{m[3]}</span>);
    else if (m[4]) out.push(<span key={k++} className={m[4] === "null" ? "j-null" : "j-bool"}>{m[4]}</span>);
    else out.push(<span key={k++} className="j-pun">{m[5]}</span>);
    last = re.lastIndex;
  }
  if (last < src.length) out.push(src.slice(last));
  return out;
}

/** edição pelo painel: grava na célula pelo mesmo caminho do grid (fica pendente até salvar) */
export interface VpEdit {
  /** célula editável; senão `reason` explica por quê */
  ok: boolean;
  reason?: string;
  /** muda quando a célula ativa muda */
  cellKey: string;
  /** texto novo (null = NULL) */
  apply(text: string | null): void;
  /** o grid chama antes de salvar: grava o rascunho aberto; true se gravou */
  flush: MutableRefObject<(() => boolean) | null>;
}

interface Props { name: string | null; type: string | null; value: Value | null; edit?: VpEdit }

// formato escolhido por coluna (fica salvo)
const FMT_KEY = "vpFormat";
const loadFmts = (): Record<string, VpFormat> => { try { return JSON.parse(localStorage.getItem(FMT_KEY) || "{}"); } catch { return {}; } };

// painel lateral com o valor inteiro da célula ativa; edita JSON/HTML/XML/texto e renderiza HTML
export default function ValuePanel({ name, type, value, edit }: Props) {
  const [fmts, setFmts] = useState(loadFmts);
  const fmt: VpFormat = (name && fmts[name.toLowerCase()]) || "auto";
  const setFmt = (f: VpFormat) => {
    if (!name) return;
    const next = { ...fmts };
    if (f === "auto") delete next[name.toLowerCase()]; else next[name.toLowerCase()] = f;
    localStorage.setItem(FMT_KEY, JSON.stringify(next));
    setFmts(next);
  };
  const view = useMemo(() => {
    if (!value) return null;
    switch (value.t) {
      case "null": return { note: "", text: "[NULL]" };
      case "bytes": {
        const all = b64ToBytes(value.v);
        const cut = all.length > MAX_BYTES;
        return {
          note: `${all.length} bytes${cut ? `; ${t.gridBytesCut} ${MAX_BYTES}` : ""}`,
          text: hexDump(cut ? all.subarray(0, MAX_BYTES) : all),
        };
      }
      case "text": {
        const v = value.v, n = `${v.length} chars`;
        if (fmt === "text") return { note: n, text: v };
        if (fmt === "xml") return { note: `XML - ${n}`, text: prettyXml(v), xml: true };
        if (fmt === "html") return { note: `HTML - ${n}`, text: v, html: true };
        const strict = prettyJson(v);
        if (strict) return { note: `${t.gridJsonPretty} - ${n}`, text: strict, json: true };
        // JSON inválido ou cortado: indenta mesmo assim (forçado, ou auto quando começa com { ou [)
        const x = v.trim();
        if (fmt === "json" || x.startsWith("{") || x.startsWith("[")) return { note: `${t.vpJsonLoose} - ${n}`, text: looseJson(x), json: true, loose: true };
        if (looksHtml(x)) return { note: `HTML - ${n}`, text: v, html: true };
        if (fmt === "auto" && x.startsWith("<") && x.endsWith(">")) return { note: `XML - ${n}`, text: prettyXml(x), xml: true };
        return { note: n, text: v };
      }
      default: return { note: "", text: String(value.v) };
    }
  }, [value, fmt]);

  // largura: arrastar a borda esquerda; duplo clique volta ao padrão
  const [width, setWidth] = useState(() => Number(localStorage.getItem("vpWidth")) || VP_DEFAULT);
  const startResize = (e: React.MouseEvent) => {
    e.preventDefault();
    const x0 = e.clientX, w0 = width;
    const host = (e.currentTarget as HTMLElement).parentElement?.parentElement;
    const max = Math.max(VP_MIN, (host?.clientWidth ?? 1200) - 200); // deixa espaço para o grid
    let last = w0;
    document.body.classList.add("resizing", "resizing-vp");
    const move = (ev: MouseEvent) => { last = Math.round(Math.min(max, Math.max(VP_MIN, w0 + x0 - ev.clientX))); setWidth(last); };
    const up = () => {
      document.body.classList.remove("resizing", "resizing-vp");
      localStorage.setItem("vpWidth", String(last));
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };
  const resetWidth = () => { setWidth(VP_DEFAULT); localStorage.removeItem("vpWidth"); };

  const [wrap, setWrap] = useState(() => localStorage.getItem("vpWrap") === "1");
  const [copied, setCopied] = useState(false);
  const toggleWrap = () => setWrap((w) => { localStorage.setItem("vpWrap", w ? "0" : "1"); return !w; });
  const copy = async () => {
    if (!view || value?.t === "null") return;
    try { await writeText(view.text); setCopied(true); setTimeout(() => setCopied(false), 1200); } catch { /* sem área de transferência */ }
  };
  const lines = view ? view.text.split("\n").length : 0;

  // HTML renderizado (liga/desliga, fica salvo)
  const isHtml = !!view && "html" in view;
  const [render, setRender] = useState(() => localStorage.getItem("vpRender") !== "0");
  const toggleRender = () => setRender((v) => { localStorage.setItem("vpRender", v ? "0" : "1"); return !v; });
  const htmlDoc = useMemo(() => (isHtml && render && value?.t === "text" ? safeHtml(value.v) : ""), [isHtml, render, value]);

  // edição direta no painel, como numa célula; `draft` null = sem mudança.
  // JSON válido aparece indentado e volta do jeito que estava (numa linha, se era assim);
  // para gravar indentado: formato Texto e editar o texto cru
  const canEdit = !!edit?.ok && value?.t !== "bytes";
  const rawText = value && value.t !== "null" && value.t !== "bytes" ? plain(value) ?? "" : "";
  const lang: ValueLang = view && "json" in view ? "json" : isHtml ? "html" : view && "xml" in view ? "xml" : "text";
  // indenta sem re-serializar (JSON.stringify perderia números grandes e o "1.0")
  const pretty = lang === "json" && prettyJson(rawText) ? looseJson(rawText.trim()) : null;
  const base = pretty ?? rawText;
  const [draft, setDraft] = useState<{ v: string; key: string; compact: boolean; wasNull: boolean } | null>(null);
  // rascunho só vale na célula/formato em que foi feito (até a troca gravá-lo)
  const dkey = `${edit?.cellKey}|${fmt}`;
  const cur = draft && draft.key === dkey ? draft : null;
  const st = useRef(draft);
  st.current = draft;
  const commitWith = (apply: ((text: string | null) => void) | undefined) => {
    const d = st.current;
    if (!d) return false;
    setDraft(null);
    if (d.wasNull && d.v === "") return false;
    apply?.(d.compact ? compactJson(d.v) ?? d.v : d.v);
    return true;
  };
  // trocou de célula/formato (ou fechou o painel) com rascunho: grava na célula de antes
  useEffect(() => {
    const ap = edit?.apply;
    return () => { commitWith(ap); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [edit?.cellKey, fmt]);
  // salvar (Ctrl+S) com rascunho: grava antes
  useEffect(() => {
    if (!edit) return;
    edit.flush.current = () => commitWith(edit.apply);
    return () => { edit.flush.current = null; };
  });
  // JSON válido: botões que gravam na célula indentado ou minificado (numa linha)
  const jsonText = canEdit && pretty ? compactJson(cur?.v ?? base) : null;
  const storedIndented = rawText.includes("\n");
  const storeJson = (indent: boolean) => {
    if (!edit || jsonText === null) return;
    setDraft(null);
    edit.apply(indent ? looseJson(jsonText) : jsonText);
  };

  return (
    // teclas ficam no painel: Ctrl+C copia só o texto selecionado aqui, não a célula do grid
    <div className="value-panel" style={{ width }} onKeyDown={(e) => { if (e.key !== "Escape") e.stopPropagation(); }}>
      <div className="vp-resize" title={t.vpResize} onMouseDown={startResize} onDoubleClick={resetWidth} />
      <div className="vp-head">
        <span className="vp-title">{"\uf1c0"} {t.gridValuePanel}</span>
      </div>
      {value ? (
        <>
          <div className="vp-meta">
            <span className="vp-name" title={name ?? ""}>{name}</span>
            {type && <span className="vp-type">{type}</span>}
          </div>
          <div className="vp-tools">
            <span className="muted">{view?.note || `${lines} ${lines === 1 ? t.vpLine : t.vpLines}`}{cur && <span className="tab-dirty"> *</span>}</span>
            <span className="vp-actions">
              {value.t === "text" && (
                <Select className="vp-fmt" value={fmt} title={t.vpFormat} onChange={(e) => setFmt(e.target.value as VpFormat)}>
                  <option value="auto">{t.vpFmtAuto}</option>
                  <option value="text">{t.vpFmtText}</option>
                  <option value="json">JSON</option>
                  <option value="xml">XML</option>
                  <option value="html">HTML</option>
                </Select>
              )}
              {isHtml && (
                <button className={"icon" + (render ? " on" : "")} title={render ? t.vpSource : t.vpRender} onClick={toggleRender}>{render ? "\uf121" : "\uf06e"}</button>
              )}
              {jsonText !== null && <>
                <button className="icon" title={t.vpJsonIndent} disabled={storedIndented && !cur} onClick={() => storeJson(true)}>{"\uf03c"}</button>
                <button className="icon" title={t.vpJsonOneLine} disabled={!storedIndented && !cur} onClick={() => storeJson(false)}>{"\uf066"}</button>
              </>}
              <button className={"icon" + (wrap ? " on" : "")} title={t.vpWrap} onClick={toggleWrap}>{"\uf035"}</button>
              <button className="icon" title={t.gridCopy} disabled={value.t === "null"} onClick={copy}>{copied ? "\uf00c" : "\uf0c5"}</button>
            </span>
          </div>

          <div className={"vp-box" + (value.t === "null" && !canEdit ? " null" : "")} title={!canEdit ? edit?.reason : undefined}>
            {isHtml && render
              ? <iframe className="vp-html" sandbox="" referrerPolicy="no-referrer" title={t.vpHtmlSafe} srcDoc={htmlDoc} />
              : canEdit
              ? <ValueEditor text={cur?.v ?? base} docKey={`${edit?.cellKey}|${fmt}`} lang={lang} wrap={wrap}
                  onChange={(v) => setDraft({ v, key: dkey, compact: !!pretty && !rawText.includes("\n"), wasNull: value.t === "null" })}
                  onCommit={() => commitWith(edit?.apply)} onBlur={() => commitWith(edit?.apply)} onCancel={() => setDraft(null)} />
              : view && "json" in view
              ? <pre className={"vp-json" + (wrap ? " wrap" : "")} tabIndex={0}
                  onKeyDown={(e) => {
                    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
                      e.preventDefault();
                      const r = document.createRange(); r.selectNodeContents(e.currentTarget);
                      const s = window.getSelection(); s?.removeAllRanges(); s?.addRange(r);
                    }
                  }}>{jsonSpans(view.text)}</pre>
              : <textarea className={wrap ? "wrap" : ""} readOnly spellCheck={false} value={view?.text ?? ""} />}
          </div>
        </>
      ) : (
        <div className="vp-empty muted">{t.gridNoCell}</div>
      )}
    </div>
  );
}
