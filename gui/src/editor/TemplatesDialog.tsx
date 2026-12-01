import { useEffect, useState } from "react";
import Select from "../components/Select";
import { t } from "../i18n";
import { ask } from "../components/Confirm";
import Spinner from "../components/Spinner";
import { editorApi, type UserTemplate } from "./api";
import { setUserTemplates } from "./templates";

const DIALECTS: [string, string][] = [
  ["all", ""], ["postgres", "PostgreSQL"], ["mysql", "MySQL"], ["mariadb", "MariaDB"],
  ["sqlite", "SQLite"], ["db2i", "Db2 for i"], ["mssql", "SQL Server"],
];
const dialectName = (d: string) => (d === "all" ? t.tplAll : DIALECTS.find((x) => x[0] === d)?.[1] ?? d);

/** Gerenciador dos templates do usuário (templates.json). */
export default function TemplatesDialog({ onClose }: { onClose(): void }) {
  const [list, setList] = useState<UserTemplate[] | null>(null);
  const [sel, setSel] = useState(0);
  const [err, setErr] = useState("");
  const [saving, setSaving] = useState(false);
  const [dirty, setDirty] = useState(false);

  useEffect(() => {
    editorApi.templatesLoad().then((l) => setList(l), (e) => { setErr(String(e)); setList([]); });
  }, []);

  const cur = list?.[sel];
  const edit = (f: Partial<UserTemplate>) => {
    setDirty(true);
    setList((l) => l!.map((x, i) => (i === sel ? { ...x, ...f } : x)));
  };
  const add = () => {
    setDirty(true);
    setList((l) => [...l!, { name: t.tplNew, abbr: "", dialect: "all", body: "" }]);
    setSel(list!.length);
  };
  const del = async () => {
    if (!cur || !(await ask(`${t.tplDeleteConfirm} ${cur.name}`, true))) return;
    setDirty(true);
    setList((l) => l!.filter((_, i) => i !== sel));
    setSel((s) => Math.max(0, s - 1));
  };
  const save = async () => {
    const bad = list!.findIndex((x) => !x.abbr.trim() || !/^\w+$/.test(x.abbr.trim()) || !x.body.trim());
    if (bad >= 0) { setSel(bad); setErr(t.tplInvalid); return; }
    setSaving(true);
    setErr("");
    const clean = list!.map((x) => ({ ...x, abbr: x.abbr.trim(), name: x.name.trim() || x.abbr.trim() }));
    try {
      await editorApi.templatesSave(clean);
      setUserTemplates(clean);
      setDirty(false);
      onClose();
    } catch (e) { setErr(String(e)); } finally { setSaving(false); }
  };
  const close = async () => {
    if (dirty && !(await ask(t.tplDiscard))) return;
    onClose();
  };

  return (
    <div className="overlay" onMouseDown={close}>
      <div className="dialog wide templates" onMouseDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => { if (e.key === "Escape") { e.stopPropagation(); close(); } }}>
        <h3>{t.tplTitle}</h3>
        <div className="tpl-body">
          <div className="tpl-list">
            {list === null && <span className="muted pad"><Spinner /> {t.entLoading}</span>}
            {list?.length === 0 && <p className="muted pad">{t.tplEmpty}</p>}
            {list?.map((x, i) => (
              <div key={i} className={"tpl-item" + (i === sel ? " on" : "")} onClick={() => setSel(i)}>
                <span className="tpl-abbr">{x.abbr || "?"}</span>
                <span className="grow">{x.name}</span>
                <span className="muted small">{dialectName(x.dialect)}</span>
              </div>
            ))}
          </div>
          {cur ? (
            <div className="form tpl-form">
              <span className="f-label">{t.tplName}</span>
              <div className="f-field"><input className="grow" value={cur.name} onChange={(e) => edit({ name: e.target.value })} /></div>
              <span className="f-label">{t.tplAbbr}</span>
              <div className="f-field">
                <input className="port" value={cur.abbr} spellCheck={false} onChange={(e) => edit({ abbr: e.target.value })} />
                <span className="f-inline">{t.tplDialect}</span>
                <Select className="grow" value={cur.dialect} onChange={(e) => edit({ dialect: e.target.value })}>
                  {DIALECTS.map(([v]) => <option key={v} value={v}>{dialectName(v)}</option>)}
                </Select>
              </div>
              <span className="f-label">{t.tplBody}</span>
              <div className="f-field">
                <textarea className="grow tpl-text" value={cur.body} spellCheck={false} rows={9}
                  onChange={(e) => edit({ body: e.target.value })} />
              </div>
            </div>
          ) : <div className="tpl-form" />}
        </div>
        <p className="muted small">{t.tplHint}</p>
        <p className="muted small">{t.tplBuiltin}: sel, selc, ins, upd, del, crt, join; Db2 for i: ffr, vct</p>
        {err && <p className="err small">{err}</p>}
        <div className="buttons">
          <button disabled={list === null} onClick={add}>{t.tplAdd}</button>
          <button disabled={!cur} onClick={del}>{t.tplDelete}</button>
          <span className="grow" />
          <button onClick={close}>{t.cancel}</button>
          <button className="primary" disabled={list === null || saving} onClick={save}>
            {saving && <Spinner />} {t.tplSave}
          </button>
        </div>
      </div>
    </div>
  );
}
