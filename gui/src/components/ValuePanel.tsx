import { useMemo, useState } from "react";
import Select from "./Select";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import type { Value } from "../api";
import { b64ToBytes } from "../grid/format";
import { t } from "../i18n";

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

export type VpFormat = "auto" | "text" | "json" | "xml";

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

interface Props { name: string | null; type: string | null; value: Value | null }

// formato escolhido por coluna (fica salvo)
const FMT_KEY = "vpFormat";
const loadFmts = (): Record<string, VpFormat> => { try { return JSON.parse(localStorage.getItem(FMT_KEY) || "{}"); } catch { return {}; } };

// painel lateral só de leitura com o valor inteiro da célula ativa
export default function ValuePanel({ name, type, value }: Props) {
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
        if (fmt === "xml") return { note: `XML - ${n}`, text: prettyXml(v) };
        const strict = prettyJson(v);
        if (strict) return { note: `${t.gridJsonPretty} - ${n}`, text: strict, json: true };
        // JSON inválido ou cortado: indenta mesmo assim (forçado, ou auto quando começa com { ou [)
        const x = v.trim();
        if (fmt === "json" || x.startsWith("{") || x.startsWith("[")) return { note: `${t.vpJsonLoose} - ${n}`, text: looseJson(x), json: true, loose: true };
        if (fmt === "auto" && x.startsWith("<") && x.endsWith(">")) return { note: `XML - ${n}`, text: prettyXml(x) };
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
    document.body.classList.add("resizing");
    const move = (ev: MouseEvent) => { last = Math.round(Math.min(max, Math.max(VP_MIN, w0 + x0 - ev.clientX))); setWidth(last); };
    const up = () => {
      document.body.classList.remove("resizing");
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
            <span className="muted">{view?.note || `${lines} ${lines === 1 ? t.vpLine : t.vpLines}`}</span>
            <span className="vp-actions">
              {value.t === "text" && (
                <Select className="vp-fmt" value={fmt} title={t.vpFormat} onChange={(e) => setFmt(e.target.value as VpFormat)}>
                  <option value="auto">{t.vpFmtAuto}</option>
                  <option value="text">{t.vpFmtText}</option>
                  <option value="json">JSON</option>
                  <option value="xml">XML</option>
                </Select>
              )}
              <button className={"icon" + (wrap ? " on" : "")} title={t.vpWrap} onClick={toggleWrap}>{"\uf035"}</button>
              <button className="icon" title={t.gridCopy} disabled={value.t === "null"} onClick={copy}>{copied ? "\uf00c" : "\uf0c5"}</button>
            </span>
          </div>

          <div className={"vp-box" + (value.t === "null" ? " null" : "")}>
            {view && "json" in view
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
