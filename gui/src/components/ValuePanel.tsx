import { useMemo } from "react";
import type { Value } from "../api";
import { b64ToBytes } from "../grid/format";
import { t } from "../i18n";

const MAX_BYTES = 64 * 1024;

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
        return j ? { note: t.gridJsonPretty, text: j } : { note: `${value.v.length} chars`, text: value.v };
      }
      default: return { note: "", text: String(value.v) };
    }
  }, [value]);

  return (
    <div className="value-panel">
      <div className="value-head muted">
        {value ? <><b>{name}</b> {type} {view?.note && <span>- {view.note}</span>}</> : t.gridNoCell}
      </div>
      {view && <textarea className={value?.t === "null" ? "null" : ""} readOnly spellCheck={false} value={view.text} />}
    </div>
  );
}
