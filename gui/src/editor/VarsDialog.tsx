import { useState } from "react";
import Select from "../components/Select";
import { t } from "../i18n";
import type { ParamMode, ParamValue } from "./api";

// últimos valores digitados (só em memória, valem para todas as abas)
const lastValues = new Map<string, string>();
const lastParams = new Map<string, ParamValue>();

export interface VarsResult {
  vars: Record<string, string>;
  params: Record<string, ParamValue>;
}

interface Props {
  /** nomes de `${var}` */
  names: string[];
  /** nomes de `:param` */
  params: string[];
  onDone(values: VarsResult | null): void;
}

const isNumber = (s: string) => /^\s*-?\d+(\.\d+)?\s*$/.test(s);

/** Pede os valores de `${var}` e `:param` antes de executar. */
export default function VarsDialog({ names, params, onDone }: Props) {
  const [vals, setVals] = useState<Record<string, string>>(() =>
    Object.fromEntries(names.map((n) => [n, lastValues.get(n) ?? ""])));
  const [pv, setPv] = useState<Record<string, ParamValue>>(() =>
    Object.fromEntries(params.map((n) => [n, lastParams.get(n) ?? { value: "", mode: "text" as ParamMode }])));
  // modo escolhido à mão (ou lembrado) não muda mais sozinho
  const [touched, setTouched] = useState<Set<string>>(() => new Set(params.filter((n) => lastParams.has(n))));
  // modo de antes de marcar NULL
  const [before, setBefore] = useState<Record<string, ParamMode>>({});

  const setValue = (n: string, value: string) => setPv((v) => {
    const mode = touched.has(n) || v[n].mode === "null" ? v[n].mode : isNumber(value) ? "literal" : "text";
    return { ...v, [n]: { value, mode } };
  });
  const setMode = (n: string, mode: ParamMode) => {
    setTouched((s) => new Set(s).add(n));
    setPv((v) => ({ ...v, [n]: { ...v[n], mode } }));
  };
  const toggleNull = (n: string, on: boolean) => {
    if (on) setBefore((x) => ({ ...x, [n]: pv[n].mode === "null" ? "text" : pv[n].mode }));
    setPv((v) => ({ ...v, [n]: { ...v[n], mode: on ? "null" : (before[n] ?? "text") } }));
  };

  const ok = () => {
    for (const n of names) lastValues.set(n, vals[n]);
    for (const n of params) lastParams.set(n, pv[n]);
    onDone({ vars: vals, params: pv });
  };

  return (
    <div className="overlay" onMouseDown={() => onDone(null)}>
      <div className="dialog wide" onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") onDone(null);
          else if (e.key === "Enter" && !(e.target instanceof HTMLSelectElement)) { e.preventDefault(); ok(); }
        }}>
        <h3>{params.length ? t.edParamsTitle : t.edVarsTitle}</h3>
        <div className="form">
          {names.length > 0 && <div className="f-section">{t.edSecVars}</div>}
          {names.map((n, i) => (
            <Row key={"v" + n} label={"${" + n + "}"}>
              <input className="grow" autoFocus={i === 0} value={vals[n]} spellCheck={false}
                onChange={(e) => setVals((v) => ({ ...v, [n]: e.target.value }))} />
            </Row>
          ))}
          {params.length > 0 && <div className="f-section">{t.edSecParams}</div>}
          {params.map((n, i) => {
            const isNull = pv[n].mode === "null";
            return (
              <Row key={"p" + n} label={":" + n}>
                <input className="grow" autoFocus={names.length === 0 && i === 0} value={pv[n].value} spellCheck={false}
                  disabled={isNull} onChange={(e) => setValue(n, e.target.value)} />
                <Select className="type" value={isNull ? (before[n] ?? "text") : pv[n].mode} disabled={isNull}
                  title={t.edParamModeHint} onChange={(e) => setMode(n, e.target.value as ParamMode)}>
                  <option value="text">{t.edParamText}</option>
                  <option value="literal">{t.edParamLiteral}</option>
                </Select>
                <label className="check">
                  <input type="checkbox" checked={isNull} onChange={(e) => toggleNull(n, e.target.checked)} />
                  NULL
                </label>
              </Row>
            );
          })}
        </div>
        <p className="muted small">{params.length ? t.edParamsHint : t.edVarsHint}</p>
        <div className="buttons">
          <button onClick={() => onDone(null)}>{t.cancel}</button>
          <button className="primary" onClick={ok}>{t.edRun}</button>
        </div>
      </div>
    </div>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <>
      <span className="f-label" title={label}>{label}</span>
      <div className="f-field">{children}</div>
    </>
  );
}
