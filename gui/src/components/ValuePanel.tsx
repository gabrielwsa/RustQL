import { useMemo, useState } from "react";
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

// painel lateral só de leitura com o valor inteiro da célula ativa
export default function ValuePanel({ name, type, value }: Props) {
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
        const j = prettyJson(value.v);
        return j ? { note: t.gridJsonPretty, text: j, json: true } : { note: `${value.v.length} chars`, text: value.v };
      }
      default: return { note: "", text: String(value.v) };
    }
  }, [value]);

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
    <div className="value-panel" style={{ width }}>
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
              <button className={"icon" + (wrap ? " on" : "")} title={t.vpWrap} onClick={toggleWrap}>{"\uf035"}</button>
              <button className="icon" title={t.gridCopy} disabled={value.t === "null"} onClick={copy}>{copied ? "\uf00c" : "\uf0c5"}</button>
            </span>
          </div>

          <div className={"vp-box" + (value.t === "null" ? " null" : "")}>
            {view && "json" in view
              ? <pre className={"vp-json" + (wrap ? " wrap" : "")} tabIndex={0}>{jsonSpans(view.text)}</pre>
              : <textarea className={wrap ? "wrap" : ""} readOnly spellCheck={false} value={view?.text ?? ""} />}
          </div>
        </>
      ) : (
        <div className="vp-empty muted">{t.gridNoCell}</div>
      )}
    </div>
  );
}
