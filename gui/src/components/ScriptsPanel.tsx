// painel "Scripts": os .sql guardados na pasta do app (Ctrl+S de um script novo grava aqui)
import { useCallback, useEffect, useState } from "react";
import { editorApi, type ScriptEntry } from "../editor/api";
import { pl, t } from "../i18n";
import { binding } from "../keymap";
import { ask } from "./Confirm";
import { ConnMenu, type MenuItem } from "./Navigator";
import { dropFolder, moveScript, putFolder, renameScriptFile, useFolders } from "../folders";
import { FolderDialog, MoveDialog } from "./FolderDialog";

const H_DEFAULT = 220, H_MIN = 90;

/** avisa o painel que a pasta mudou (salvou, renomeou...) */
export const scriptsChanged = () => window.dispatchEvent(new Event("rustql:scripts-changed"));

const when = (s: number) => {
  const d = new Date(s * 1000), now = new Date();
  return d.toDateString() === now.toDateString()
    ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : d.toLocaleDateString([], { day: "2-digit", month: "2-digit" });
};

interface Props {
  /** caminhos abertos em abas (marca e ativa em vez de abrir de novo) */
  openPaths: Set<string>;
  onOpen(f: { name: string; path: string; text: string }): void;
  onNew(): void;
  onRenamed(oldPath: string, f: { name: string; path: string }): void;
  onError(e: unknown): void;
}

export default function ScriptsPanel({ openPaths, onOpen, onNew, onRenamed, onError }: Props) {
  const [list, setList] = useState<ScriptEntry[]>([]);
  const [open, setOpen] = useState(() => localStorage.getItem("scriptsOpen") !== "0");
  const [h, setH] = useState(() => Number(localStorage.getItem("scriptsH")) || H_DEFAULT);
  const [q, setQ] = useState("");
  const [menu, setMenu] = useState<{ at: { x: number; y: number; alignRight?: boolean }; s: ScriptEntry } | null>(null);
  const [renaming, setRenaming] = useState<{ s: ScriptEntry; v: string; err?: string } | null>(null);
  // pastas (virtuais: o arquivo fica na pasta Scripts; aqui só se agrupa)
  const fs = useFolders();
  const [fMenu, setFMenu] = useState<{ name: string; at: { x: number; y: number; alignRight?: boolean } } | null>(null);
  const [fDlg, setFDlg] = useState<{ old: string | null } | null>(null);
  const [moving, setMoving] = useState<ScriptEntry | null>(null);
  const [shut, setShut] = useState<Set<string>>(() => {
    try { return new Set(JSON.parse(localStorage.getItem("scrShutFolders") ?? "[]") as string[]); } catch { return new Set(); }
  });
  const toggleFolder = (k: string) => setShut((x) => {
    const n = new Set(x);
    if (n.has(k)) n.delete(k); else n.add(k);
    localStorage.setItem("scrShutFolders", JSON.stringify([...n]));
    return n;
  });
  const folderNames = Object.keys(fs.script).sort((a, b) => a.localeCompare(b));
  const removeFolder = async (name: string) => {
    const n = list.filter((x) => fs.scriptIn[x.name] === name).length;
    if (n && !(await ask(pl(n, t.fldDeleteAskS, t.fldDeleteAskS1).replace("{0}", name).replace("{1}", String(n))))) return;
    dropFolder("script", name);
  };

  const load = useCallback(() => { editorApi.scriptsList().then(setList).catch(onError); }, [onError]);
  useEffect(() => {
    load();
    window.addEventListener("rustql:scripts-changed", load);
    return () => window.removeEventListener("rustql:scripts-changed", load);
  }, [load]);

  const toggle = () => setOpen((o) => { localStorage.setItem("scriptsOpen", o ? "0" : "1"); return !o; });
  // arrastar a borda de cima muda a altura
  const startResize = (e: React.MouseEvent) => {
    e.preventDefault();
    const y0 = e.clientY, h0 = h;
    let last = h0;
    document.body.classList.add("resizing-v");
    const move = (ev: MouseEvent) => { last = Math.round(Math.min(window.innerHeight - 200, Math.max(H_MIN, h0 + y0 - ev.clientY))); setH(last); };
    const up = () => {
      document.body.classList.remove("resizing-v");
      localStorage.setItem("scriptsH", String(last));
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  const openOne = async (s: ScriptEntry) => {
    try { onOpen(await editorApi.scriptsRead(s.name)); } catch (e) { onError(e); }
  };
  const doRename = async () => {
    if (!renaming) return;
    const { s, v } = renaming;
    if (!v.trim() || v.trim() === s.name || v.trim() === s.name.replace(/\.sql$/i, "")) { setRenaming(null); return; }
    // erro (nome já existe...): o campo continua aberto com o motivo, não só na barra de status
    try { const f = await editorApi.scriptsRename(s.name, v.trim()); renameScriptFile(s.name, f.name); setRenaming(null); onRenamed(s.path, f); load(); }
    catch (e) { setRenaming({ s, v, err: String(e) }); }
  };
  const remove = async (s: ScriptEntry) => {
    if (!(await ask(`${t.scrDeleteAsk} ${s.name}?`, true))) return;
    try { await editorApi.scriptsDelete(s.name); moveScript(s.name, ""); load(); } catch (e) { onError(e); }
  };

  const shown = q.trim() ? list.filter((s) => s.name.toLowerCase().includes(q.trim().toLowerCase())) : list;
  const items = (s: ScriptEntry): MenuItem[] => [
    { label: t.scrOpen, icon: "\uf15c", run: () => openOne(s) },
    { label: t.scrRename, icon: "\uf044", run: () => setRenaming({ s, v: s.name.replace(/\.sql$/i, "") }) },
    { label: t.fldMoveTo, icon: "\uf07b", run: () => setMoving(s) },
    { label: t.scrDelete, icon: "\uf1f8", danger: true, sep: true, run: () => remove(s) },
  ];

  return (
    <div className={"scripts-panel" + (open ? "" : " closed")} style={open ? { height: h } : undefined}>
      {open && <div className="scripts-resize" title={t.resizeHint} onMouseDown={startResize} onDoubleClick={() => { setH(H_DEFAULT); localStorage.removeItem("scriptsH"); }} />}
      <div className="panel-head scripts-head">
        <button className="scripts-title" onClick={toggle} title={open ? t.collapse : t.expand}>
          <span className="caret">{open ? "\uf107" : "\uf105"}</span> {t.scrTitle}
          <span className="scr-count">{list.length}</span>
        </button>
        <span className="head-icons">
          <button className="icon" title={`${t.kScripts} (${binding("app.scripts")})`} onClick={() => window.dispatchEvent(new Event("rustql:scripts-picker"))}>{"\uf002"}</button>
          <button className="icon" title={t.scrFolder} onClick={() => editorApi.scriptsOpenDir().catch(onError)}>{"\uf07c"}</button>
          <button className="icon" title={t.scrRefresh} onClick={load}>{"\uf021"}</button>
          <button className="icon" title={t.fldNew} onClick={() => setFDlg({ old: null })}>{"\u{F0257}"}</button>
          <button className="icon" title={t.scrNew} onClick={onNew}>{"\uf067"}</button>
        </span>
      </div>
      {open && (
        <>
          {list.length > 6 && (
            <div className="nav-filter">
              <span className="muted">{"\uf002"}</span>
              <input value={q} placeholder={t.scrFilter} spellCheck={false} onChange={(e) => setQ(e.target.value)}
                onKeyDown={(e) => e.key === "Escape" && setQ("")} />
            </div>
          )}
          <div className="scripts-list">
            {list.length === 0 && <div className="muted pad small">{t.scrEmpty}</div>}
            {(() => {
              // pastas primeiro (com os scripts dela), depois os scripts sem pasta
              const inF = (x: ScriptEntry) => (fs.scriptIn[x.name] && fs.script[fs.scriptIn[x.name]] ? fs.scriptIn[x.name] : "");
              const rows = (arr: ScriptEntry[]) => arr.map((s) => (
              renaming?.s.name === s.name ? (
                <div key={s.name} className="node script-row">
                  <span className="scr-ic">{"\uf1c0"}</span>
                  <input autoFocus className="scr-rename" value={renaming.v} spellCheck={false}
                    onFocus={(e) => e.currentTarget.select()}
                    onChange={(e) => setRenaming({ s, v: e.target.value })}
                    onBlur={() => { if (!renaming.err) doRename(); }}
                    onKeyDown={(e) => { if (e.key === "Enter") doRename(); else if (e.key === "Escape") setRenaming(null); }} />
                  {renaming.err && <span className="scr-rename-err" title={renaming.err}>{renaming.err}</span>}
                </div>
              ) : (
                <div key={s.name} className={"node script-row" + (openPaths.has(s.path) ? " open" : "") + (menu?.s.name === s.name ? " sel" : "")}
                  title={`${s.path}\n${(s.size / 1024).toFixed(1)} KB`}
                  onClick={() => openOne(s)}
                  onContextMenu={(e) => { e.preventDefault(); setMenu({ at: { x: e.clientX, y: e.clientY }, s }); }}>
                  <span className="scr-ic">{"\uf15c"}</span>
                  <span className="name">{s.name.replace(/\.sql$/i, "")}</span>
                  <span className="muted small scr-when">{when(s.modified)}</span>
                  <button className="icon more" title={t.options}
                    onClick={(e) => { e.stopPropagation(); const r = e.currentTarget.getBoundingClientRect(); setMenu({ at: { x: r.right, y: r.bottom + 2, alignRight: true }, s }); }}>
                    {"\uf141"}
                  </button>
                </div>
              )
            ));
              return <>
                {folderNames.map((fname) => {
                  const kids = shown.filter((x) => inF(x) === fname);
                  if (q.trim() && !kids.length) return null;
                  const closed = !q.trim() && shut.has(fname);
                  const col = fs.script[fname]?.color;
                  return (
                    <div key={"f:" + fname}>
                      <div className={"node folder-node" + (fMenu?.name === fname ? " sel" : "")} title={t.navFolderHint}
                        style={col ? { ["--fc" as string]: col } : undefined} onClick={() => toggleFolder(fname)}
                        onContextMenu={(e) => { e.preventDefault(); setFMenu({ name: fname, at: { x: e.clientX, y: e.clientY } }); }}>
                        <span className="caret clickable">{closed ? "\uf105" : "\uf107"}</span>
                        <span className="folder-ic">{closed ? "\uf07b" : "\uf07c"}</span>
                        <span className="name">{fname}</span>
                        <span className="muted small folder-count">{kids.length}</span>
                        <button className="icon more" title={t.options}
                          onClick={(e) => { e.stopPropagation(); const r = e.currentTarget.getBoundingClientRect(); setFMenu({ name: fname, at: { x: r.right, y: r.bottom + 2, alignRight: true } }); }}>{"\uf141"}</button>
                      </div>
                      {!closed && <div className="folder-kids" style={col ? { borderLeftColor: col } : undefined}>{rows(kids)}</div>}
                    </div>
                  );
                })}
                {rows(shown.filter((x) => !inF(x)))}
              </>;
            })()}
          </div>
        </>
      )}
      {menu && <ConnMenu at={menu.at} items={items(menu.s)} onClose={() => setMenu(null)} />}
      {fMenu && (
        <ConnMenu at={fMenu.at} onClose={() => setFMenu(null)} items={[
          { label: t.fldEdit, icon: "\uf044", run: () => setFDlg({ old: fMenu.name }) },
          { label: t.fldDelete, icon: "\uf1f8", danger: true, sep: true, run: () => void removeFolder(fMenu.name) },
        ]} />
      )}
      {fDlg && (
        <FolderDialog initial={fDlg.old ? { name: fDlg.old, color: fs.script[fDlg.old]?.color ?? "" } : null} taken={folderNames}
          onClose={() => setFDlg(null)} onSave={(n, col) => { putFolder("script", n, col, fDlg.old ?? undefined); setFDlg(null); }} />
      )}
      {moving && (
        <MoveDialog what={moving.name.replace(/\.sql$/i, "")} folders={folderNames} current={fs.scriptIn[moving.name] ?? ""}
          onClose={() => setMoving(null)} onMove={(v) => { moveScript(moving.name, v); setMoving(null); }} />
      )}
    </div>
  );
}
