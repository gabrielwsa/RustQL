import { useMemo, useState } from "react";
import { t } from "../i18n";
import type { PlanResult } from "./api";
import { parsePlan, type PlanNode } from "./plan";

/** Sub-aba "Plano": árvore indentada ou texto cru. */
export default function PlanView({ plan }: { plan: PlanResult }) {
  const parsed = useMemo(() => {
    try { return { ok: parsePlan(plan.format, plan.raw) }; } catch (e) { return { err: String(e) }; }
  }, [plan]);
  const [raw, setRaw] = useState(false);
  const showRaw = raw || !!parsed.err;
  const pretty = useMemo(() => {
    if (plan.format === "text") return plan.raw;
    try { return JSON.stringify(JSON.parse(plan.raw), null, 2); } catch { return plan.raw; }
  }, [plan]);

  return (
    <div className="plan">
      <div className="plan-bar">
        <button className={showRaw ? "" : "on"} disabled={!!parsed.err} onClick={() => setRaw(false)}>{t.edPlanTree}</button>
        <button className={showRaw ? "on" : ""} onClick={() => setRaw(true)}>{t.edPlanRaw}</button>
        {parsed.ok?.summary.map((s) => <span key={s} className="muted small">{s}</span>)}
        {parsed.err && <span className="err small">{parsed.err}</span>}
        <span className="muted small path" title={plan.sql}>{plan.sql}</span>
      </div>
      {showRaw ? (
        <pre className="plan-raw">{pretty}</pre>
      ) : (
        <div className="plan-tree">
          {parsed.ok!.nodes.length === 0 && <p className="muted">{t.entNone}</p>}
          {parsed.ok!.nodes.map((n, i) => <Node key={i} n={n} depth={0} />)}
        </div>
      )}
    </div>
  );
}

function Node({ n, depth }: { n: PlanNode; depth: number }) {
  const [open, setOpen] = useState(true);
  const has = n.children.length > 0;
  return (
    <>
      <div className={"plan-node" + (n.warn ? " warn" : "")} style={{ paddingLeft: 8 + depth * 18 }}
        title={n.warn ? t.edPlanFullScan : undefined}>
        <span className="caret" onClick={() => has && setOpen(!open)}>{has ? (open ? "\uf107" : "\uf105") : ""}</span>
        <span className="plan-label">{n.label}</span>
        {n.relation && <span className="plan-rel">{n.relation}</span>}
        {n.cost != null && <span className="muted">{t.edPlanCost} {n.cost}</span>}
        {n.rows != null && <span className="muted">{t.edPlanRows} {n.rows}</span>}
        {n.actual && <span className="plan-actual">{t.edPlanActual} {n.actual}</span>}
        {n.extra.map((e, i) => <span key={i} className="muted small plan-extra">{e}</span>)}
      </div>
      {open && n.children.map((c, i) => <Node key={i} n={c} depth={depth + 1} />)}
    </>
  );
}
