import { useCallback, useEffect, useState } from "react";
import { api, ConnectionConfig } from "../api";
import { t } from "../i18n";
import { Entity, entityApi, EntityForeignKey, humanSize } from "../entity/api";
import "../entity/entity.css";
import ColumnsEditor from "./ColumnsEditor";
import ErdView from "./ErdView";
import PropsEditor from "./PropsEditor";
import { ddlSupported } from "../objects/api";
import { tint, useProfiles } from "../profiles";

type Sub = "props" | "columns" | "indexes" | "constraints" | "fks" | "refs" | "triggers" | "ddl" | "erd";

interface Props {
  conn: ConnectionConfig;
  path: string[];
  isConnected: boolean;
  onViewData(c: ConnectionConfig, path: string[]): void;
  /** tabela renomeada nos detalhes: a aba passa a apontar para o nome novo */
  onRenamed?(path: string[]): void;
}

// editor de entidade (somente leitura): estrutura lida do catálogo do banco
export default function EntityEditor({ conn, path, isConnected, onViewData, onRenamed }: Props) {
  const [ent, setEnt] = useState<Entity | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sub, setSub] = useState<Sub>("props");
  const [ddl, setDdl] = useState<string | null>(null);
  const [gen, setGen] = useState(0);
  const profs = useProfiles();

  const key = path.join("\u0000");
  useEffect(() => {
    if (!isConnected) { setError(t.notConnected); return; }
    let live = true;
    setEnt(null); setError(null); setDdl(null);
    entityApi.get(conn.id, path).then(
      (e) => live && setEnt(e),
      (e) => live && setError(String(e)),
    );
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [conn.id, key, gen, isConnected]);

  const loadDdl = useCallback(() => {
    setDdl(t.entLoading);
    api.ddl(conn.id, path).then((d) => setDdl(d), (e) => setDdl(`-- ${String(e)}`));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [conn.id, key]);

  const pick = (s: Sub) => {
    setSub(s);
    if (s === "ddl" && ddl === null && isConnected) loadDdl();
  };

  const tabs: [Sub, string, number | null][] = [
    ["props", t.entProps, null],
    ["columns", t.entColumns, ent?.columns.length ?? null],
    ["indexes", t.entIndexes, ent?.indexes.length ?? null],
    ["constraints", t.entConstraints, ent?.constraints.length ?? null],
    ["fks", t.entFks, ent?.foreign_keys.length ?? null],
    ["refs", t.entRefs, ent?.references.length ?? null],
    ["triggers", t.entTriggers, ent?.triggers.length ?? null],
    ["ddl", t.entDdl, null],
    ...(ent?.kind !== "view" ? [["erd", t.erdMenu, null] as [Sub, string, number | null]] : []),
  ];

  const tn = tint(conn, profs);
  const title = [conn.name, ...path.filter((_, i) => i !== path.length - 2)].join(" / ");

  return (
    <div className={"entity" + tn.cls} style={{ ...tn.style, background: "var(--bg)" }}>
      <div className="toolbar">
        <span className="ent-kind">{ent?.kind === "view" ? "\uf06e" : "\uf0ce"}</span>
        <span className="ent-title">{title}</span>
        <span className="grow" />
        <button className="icon" title={t.refresh} disabled={!isConnected} onClick={() => setGen(gen + 1)}>{"\uf021"}</button>
      </div>
      <div className="panel-tabs">
        {tabs.map(([k, label, n]) => (
          <button key={k} className={sub === k ? "on" : ""} onClick={() => pick(k)}>
            {label}{n ? <span className="muted small"> {n}</span> : null}
          </button>
        ))}
        <button title={t.entDataHint} onClick={() => onViewData(conn, path)}>{t.entData}</button>
      </div>
      <div className="ent-body">
        {error ? <div className="msg err">{error}</div>
          : sub === "erd" ? <div className="ent-erd"><ErdView conn={conn} base={conn.driver === "sqlite" ? [] : path.slice(0, 1)} focus={path} isConnected={isConnected} /></div>
          : sub === "ddl" ? <pre className="ent-ddl">{ddl ?? ""}</pre>
          : !ent ? <div className="muted pad">{t.entLoading}</div>
          : sub === "props" && ddlSupported(conn.driver)
            ? <PropsEditor conn={conn} ent={ent} path={path} onApplied={() => setGen((g) => g + 1)} onRenamed={(p) => onRenamed?.(p)} />
          : sub === "columns" && ent.kind !== "view" && ddlSupported(conn.driver) && !conn.read_only
            ? <ColumnsEditor conn={conn} ent={ent} onApplied={() => setGen((g) => g + 1)} />
          : <Section ent={ent} sub={sub} />}
      </div>
    </div>
  );
}

function Section({ ent, sub }: { ent: Entity; sub: Sub }) {
  const list = (v: string[]) => v.join(", ");
  switch (sub) {
    case "props":
      return (
        <Table head={[t.entName, t.entValue]} rows={[
          [t.entName, ent.name],
          ...(ent.schema ? [["Schema", ent.schema]] : []),
          ...ent.properties.map(([k, v]) => [t.entProp[k] ?? k, k === "size" ? humanSize(v) : v]),
        ]} />
      );
    case "columns":
      return (
        <Table
          head={["#", t.entName, t.entType, t.entNullable, t.entDefault, t.entComment]}
          rows={ent.columns.map((c) => [
            String(c.position),
            <span>{c.pk && <span className="ent-pk" title="PK">{"\uf084"} </span>}{c.name}</span>,
            c.data_type,
            c.nullable ? "\uf00c" : "",
            c.default ?? "",
            c.comment ?? "",
          ])}
        />
      );
    case "indexes":
      return (
        <Table head={[t.entName, t.entUnique, t.entCols, t.entKind]}
          rows={ent.indexes.map((i) => [i.name, i.unique ? "\uf00c" : "", list(i.columns), i.kind ?? ""])} />
      );
    case "constraints":
      return (
        <Table head={[t.entName, t.entKind, t.entCols, t.entDefinition]}
          rows={ent.constraints.map((c) => [c.name, c.kind.toUpperCase(), list(c.columns), c.definition ?? ""])} />
      );
    case "fks":
      return <FkTable fks={ent.foreign_keys} incoming={false} />;
    case "refs":
      return <FkTable fks={ent.references} incoming />;
    case "triggers":
      return (
        <Table head={[t.entName, t.entTiming, t.entEvent, t.entDefinition]}
          rows={ent.triggers.map((x) => [x.name, x.timing, x.event, <pre className="ent-code">{x.definition ?? ""}</pre>])} />
      );
    default:
      return null;
  }
}

function FkTable({ fks, incoming }: { fks: EntityForeignKey[]; incoming: boolean }) {
  const q = (s: string | null, n: string) => (s ? `${s}.${n}` : n);
  return incoming ? (
    <Table head={[t.entName, t.entTable, t.entCols, t.entRefCols, t.entOnUpdate, t.entOnDelete]}
      rows={fks.map((f) => [f.name, q(f.schema, f.table), f.columns.join(", "), f.ref_columns.join(", "), f.on_update ?? "", f.on_delete ?? ""])} />
  ) : (
    <Table head={[t.entName, t.entCols, t.entRefTable, t.entRefCols, t.entOnUpdate, t.entOnDelete]}
      rows={fks.map((f) => [f.name, f.columns.join(", "), q(f.ref_schema, f.ref_table), f.ref_columns.join(", "), f.on_update ?? "", f.on_delete ?? ""])} />
  );
}

function Table({ head, rows }: { head: string[]; rows: React.ReactNode[][] }) {
  if (rows.length === 0) return <div className="muted pad">{t.entNone}</div>;
  return (
    <table className="grid ent-grid">
      <thead><tr>{head.map((h) => <th key={h}>{h}</th>)}</tr></thead>
      <tbody>
        {rows.map((r, i) => <tr key={i}>{r.map((c, j) => <td key={j}>{c}</td>)}</tr>)}
      </tbody>
    </table>
  );
}
