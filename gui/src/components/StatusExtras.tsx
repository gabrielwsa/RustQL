import { useEffect, useState } from "react";
import { editorApi, type ScriptEntry } from "../editor/api";
import { t } from "../i18n";
import type { ConnectionConfig } from "../api";
import { ProfileDot } from "./ProfileEditor";
import { scriptConn } from "../scriptConn";

// --- tela inicial: scripts recentes ------------------------------------------------------

const when = (s: number) => new Date(s * 1000).toLocaleString([], { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });

/** últimos scripts mexidos (pasta Scripts), com a conexão usada por último */
export function HomeRecent({ conns, onOpen }: { conns: ConnectionConfig[]; onOpen(f: { name: string; path: string; text: string }): void }) {
  const [list, setList] = useState<ScriptEntry[] | null>(null);
  useEffect(() => {
    editorApi.scriptsList().then(
      (l) => setList([...l].sort((a, b) => b.modified - a.modified).slice(0, 8)),
      () => setList([]),
    );
  }, []);
  if (!list?.length) return null;
  return (
    <div className="home-recent">
      <div className="home-h">{t.homeRecent}</div>
      {list.map((s) => {
        const c = conns.find((k) => k.id === scriptConn(s.path));
        return (
          <button key={s.path} className="home-item" title={s.path}
            onClick={() => editorApi.scriptsRead(s.name).then((f) => onOpen({ name: s.name, path: f.path, text: f.text }), () => {})}>
            <span className="home-ic">{"\uf1c0"}</span>
            <span className="home-nm">{s.name.replace(/\.sql$/i, "")}</span>
            <span className="home-meta">{c && <><ProfileDot conn={c} />{c.name} · </>}{when(s.modified)}</span>
          </button>
        );
      })}
    </div>
  );
}
