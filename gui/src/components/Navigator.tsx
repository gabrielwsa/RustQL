import { invoke } from "@tauri-apps/api/core";
import { binding } from "../keymap";
import SettingsDialog from "./SettingsDialog";
import { settings } from "../settings";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import Spinner from "./Spinner";
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api, ConnectionConfig, DbObject, DriverInfo, qualifiedName } from "../api";
import { t } from "../i18n";
import { isEntityPath, SCHEMA_FILTER } from "../entity/api";
import "../entity/entity.css";
import ObjectDialog from "../objects/ObjectDialog";
import TransferDialog from "../objects/TransferDialog";
import type { Hit } from "./QuickOpen";
import { ddlSupported, ObjAction, ObjTarget, splitPath } from "../objects/api";
import { tint, useProfiles } from "../profiles";
import { ProfileDot } from "./ProfileEditor";
import { isFavorite, toggleFavorite, useFavorites } from "../favorites";

// glifos Nerd Font
const KIND_ICON: Record<string, string> = {
  database: "\uf1c0", schema: "\uf07b", folder: "\uf07b", table: "\uf0ce", view: "\uf06e",
  column: "\uf0db", index: "\uf0cb", constraint: "\uf023", foreignkey: "\uf0c1",
  trigger: "\uf0e7", function: "\uf121", procedure: "\uf121", sequence: "\uf292", user: "\uf007",
};

export interface TreeActions {
  onViewData(c: ConnectionConfig, path: string[]): void;
  onDdl(c: ConnectionConfig, path: string[]): void;
  /** abre o editor de entidade (duplo clique em tabela/view) */
  onOpenEntity?(c: ConnectionConfig, path: string[]): void;
  /** abre um script novo ("Abrir no editor" dos diálogos de objetos) */
  onOpenScript?(c: ConnectionConfig, title: string, sql: string): void;
  onError(e: unknown): void;
}

interface Props extends TreeActions {
  conns: ConnectionConfig[];
  drivers: DriverInfo[];
  connected: Map<string, string>;
  connecting: Set<string>;
  selected: string | null;
  /** tabelas/views abertas em alguma aba (chave conexão + caminho) e se é a aba ativa */
  openObjs?: Map<string, boolean>;
  onSelect(id: string): void;
  onNew(): void;
  onImport(): void;
  onEdit(c: ConnectionConfig): void;
  onRemove(c: ConnectionConfig): void;
  onToggleConnect(c: ConnectionConfig): void;
  /** conexão salva por aqui (filtro de schemas): recarregar a lista */
  onConnChanged?(): void;
}

// estado da árvore: filhos carregados e nós abertos, por conexão + caminho
const SEP = "\u0000";
const nodeKey = (connId: string, path: string[]) => [connId, ...path].join(SEP);

type Loaded = DbObject[] | "loading" | { error: string };

/** filtro por tipo da árvore: esconde as pastas das outras categorias */
type KindF = "all" | "tables" | "views" | "routines";
const KIND_FOLDERS: Record<Exclude<KindF, "all">, string[]> = { tables: ["tables"], views: ["views"], routines: ["functions", "procedures"] };
/** pastas de categoria (as de dentro da tabela, como colunas e índices, não entram no filtro) */
const CAT_FOLDERS = new Set(["tables", "views", "functions", "procedures", "sequences"]);

interface Tree {
  kindF: KindF;
  openObjs: Map<string, boolean>;
  /** nó que pisca (revelado pela aba) */
  flash: string | null;
  cache: Map<string, Loaded>;
  open: Set<string>;
  load(conn: ConnectionConfig, path: string[]): void;
  toggle(key: string): void;
  /** conexões ativas recolhidas (árvore escondida, sessão continua aberta) */
  collapsed: Set<string>;
  toggleConn(id: string): void;
  filter: string;
  /** nós com algum descendente carregado que casa com o filtro */
  hits: Set<string>;
  actions: TreeActions;
  /** abre o diálogo de criar/renomear/excluir objeto */
  openObj(o: ObjTarget): void;
  /** abre o diálogo de copiar tabela para outra conexão */
  copyTable(c: ConnectionConfig, path: string[]): void;
}

const TreeCtx = createContext<Tree | null>(null);
const useTree = () => useContext(TreeCtx)!;

const label = (o: DbObject) => (o.kind === "folder" ? (t.folders[o.name] ?? o.name) : o.name);

function Highlight({ text, filter }: { text: string; filter: string }) {
  const i = filter ? text.toLowerCase().indexOf(filter) : -1;
  if (i < 0) return <>{text}</>;
  return <>{text.slice(0, i)}<mark className="hl">{text.slice(i, i + filter.length)}</mark>{text.slice(i + filter.length)}</>;
}

export default function Navigator(p: Props) {
  const [cache, setCache] = useState<Map<string, Loaded>>(new Map());
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [filterRaw, setFilter] = useState("");
  const [kindF, setKindF] = useState<KindF>("all");
  const [editFilter, setEditFilter] = useState<ConnectionConfig | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [objDlg, setObjDlg] = useState<ObjTarget | null>(null);
  const [copySrc, setCopySrc] = useState<{ conn: ConnectionConfig; path: string[] } | null>(null);
  // "Exportar..." vindo de fora da árvore (menu da aba)
  useEffect(() => {
    const h = (e: Event) => {
      const d = (e as CustomEvent<{ connId: string; path: string[] }>).detail;
      const c = p.conns.find((x) => x.id === d.connId);
      if (c) setCopySrc({ conn: c, path: d.path });
    };
    window.addEventListener("rustql:export", h);
    return () => window.removeEventListener("rustql:export", h);
  }, [p.conns]);
  const filter = filterRaw.trim().toLowerCase();
  // busca no catálogo de todas as conexões abertas (todos os schemas/bibliotecas, não só o que foi carregado)
  const [dbHits, setDbHits] = useState<{ hits: Hit[]; skipped: string[]; busy: boolean } | null>(null);
  const connectedKey = [...p.connected.keys()].sort().join(",");
  useEffect(() => {
    if (filter.length < 2 || !connectedKey) { setDbHits(null); return; }
    let alive = true;
    setDbHits((d) => ({ hits: d?.hits ?? [], skipped: [], busy: true }));
    const h = setTimeout(() => {
      invoke<{ hits: Hit[]; skipped: string[] }>("search_objects", { query: filter, limit: 50 }).then(
        (r) => alive && setDbHits({ ...r, busy: false }),
        () => alive && setDbHits({ hits: [], skipped: [], busy: false }),
      );
    }, 300);
    return () => { alive = false; clearTimeout(h); };
  }, [filter, connectedKey]);
  // geração por conexão: resposta de carga antiga (antes de atualizar) é descartada
  const gens = useRef(new Map<string, number>());
  const onError = useRef(p.onError);
  onError.current = p.onError;

  const load = useCallback((conn: ConnectionConfig, path: string[]) => {
    const k = nodeKey(conn.id, path);
    const gen = gens.current.get(conn.id) ?? 0;
    const alive = () => (gens.current.get(conn.id) ?? 0) === gen;
    setCache((m) => new Map(m).set(k, "loading"));
    api.children(conn.id, path).then(
      (r) => alive() && setCache((m) => new Map(m).set(k, r)),
      (e) => { if (alive()) { setCache((m) => new Map(m).set(k, { error: String(e) })); onError.current(e); } },
    );
  }, []);

  const toggle = useCallback((k: string) => setOpen((s) => {
    const n = new Set(s);
    if (n.has(k)) n.delete(k); else n.add(k);
    return n;
  }), []);

  // descarta o que foi carregado de uma conexão (atualizar, desconectar, filtro novo)
  const reset = useCallback((connId: string, keepOpen = false) => {
    gens.current.set(connId, (gens.current.get(connId) ?? 0) + 1);
    const mine = (k: string) => k === connId || k.startsWith(connId + SEP);
    setCache((m) => new Map([...m].filter(([k]) => !mine(k))));
    if (!keepOpen) setOpen((s) => new Set([...s].filter((k) => !mine(k))));
  }, []);
  // estrutura mudou fora da árvore (renomear tabela nos detalhes): recarrega mantendo aberto
  useEffect(() => {
    const h = (e: Event) => reset((e as CustomEvent<string>).detail, true);
    window.addEventListener("rustql:refresh-tree", h);
    return () => window.removeEventListener("rustql:refresh-tree", h);
  }, [reset]);

  // nós que têm descendente carregado casando com o filtro
  const hits = useMemo(() => {
    const out = new Set<string>();
    if (!filter) return out;
    const visit = (k: string): boolean => {
      const kids = cache.get(k);
      if (!Array.isArray(kids)) return false;
      let any = false;
      for (const o of kids) {
        if (label(o).toLowerCase().includes(filter)) any = true;
        if (visit(k + SEP + o.name)) any = true;
      }
      if (any) out.add(k);
      return any;
    };
    for (const c of p.conns) visit(c.id);
    return out;
  }, [cache, filter, p.conns]);

  // agrupa por pasta, como o "Database Navigator" do DBeaver; `/` aninha (N1:
  // "Testes/MySQL" fica dentro de "Testes", igual às pastas importadas do DBeaver)
  const groups = new Map<string, FolderNode>();
  for (const c of [...p.conns].sort((a, b) => a.name.localeCompare(b.name))) {
    if (filter && !c.name.toLowerCase().includes(filter) && !hits.has(c.id)) continue;
    const parts = (c.folder ?? "").split("/").map((s) => s.trim()).filter(Boolean);
    const top = parts[0] ?? "";
    let node: FolderNode | undefined = groups.get(top);
    if (!node) groups.set(top, (node = { name: top, conns: [], kids: new Map() }));
    for (const name of parts.slice(1)) {
      let k: FolderNode | undefined = node.kids.get(name);
      if (!k) node.kids.set(name, (k = { name, conns: [], kids: new Map() }));
      node = k;
    }
    node.conns.push(c);
  }
  const renderFolder = (f: FolderNode, key: string, depth: number): React.ReactNode => (
    <div key={key} className={depth ? "folder-sub" : undefined}>
      {f.name && <div className="folder">{"\uf07b"} {f.name}</div>}
      {f.conns.map((c) => <ConnNode key={c.id} c={c} {...p} onReset={reset} onFilterEdit={setEditFilter} />)}
      {[...f.kids.values()].sort((a, b) => a.name.localeCompare(b.name)).map((k) => renderFolder(k, `${key}/${k.name}`, depth + 1))}
    </div>
  );

  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const toggleConn = useCallback((id: string) => setCollapsed((s) => {
    const n = new Set(s);
    if (n.has(id)) n.delete(id); else n.add(id);
    return n;
  }), []);
  // conexão que acabou de conectar começa recolhida (abre com um clique)
  const prevConnected = useRef<Set<string>>(new Set(p.connected.keys()));
  useEffect(() => {
    const now = new Set(p.connected.keys());
    const fresh = [...now].filter((id) => !prevConnected.current.has(id));
    prevConnected.current = now;
    if (fresh.length) setCollapsed((s) => new Set([...s, ...fresh]));
  }, [p.connected]);
  // duplo clique na aba: abre a árvore até o objeto da aba, rola até ele e pisca
  const [reveal, setReveal] = useState<string | null>(null);
  const [flash, setFlash] = useState<string | null>(null);
  useEffect(() => {
    const h = (e: Event) => {
      const d = (e as CustomEvent<{ connId: string; path: string[] | null }>).detail;
      const c = p.conns.find((x) => x.id === d.connId);
      if (!c) return;
      p.onSelect(c.id);
      setFilter("");
      const path = d.path && p.connected.has(c.id) ? d.path : null;
      if (path) {
        setCollapsed((s) => { const n = new Set(s); n.delete(c.id); return n; });
        setOpen((s) => {
          const n = new Set(s);
          for (let k = 1; k < path.length; k++) n.add(nodeKey(c.id, path.slice(0, k)));
          return n;
        });
      }
      setReveal(path ? nodeKey(c.id, path) : c.id);
    };
    window.addEventListener("rustql:reveal", h);
    return () => window.removeEventListener("rustql:reveal", h);
  });
  useEffect(() => {
    if (!reveal) return;
    let tries = 0;
    const iv = setInterval(() => {
      // a chave tem \u0000 (CSS.escape troca por U+FFFD): compara direto
      const el = [...document.querySelectorAll<HTMLElement>(".navigator [data-key]")].find((n) => n.dataset.key === reveal);
      if (el) {
        clearInterval(iv);
        el.scrollIntoView({ block: "center" });
        setFlash(reveal);
        setReveal(null);
        setTimeout(() => setFlash((f) => (f === reveal ? null : f)), 1600);
      } else if (++tries > 50) { clearInterval(iv); setReveal(null); }
    }, 100);
    return () => clearInterval(iv);
  }, [reveal]);
  const collapseAll = () => setCollapsed(new Set(p.conns.filter((c) => p.connected.has(c.id)).map((c) => c.id)));
  // achados no catálogo: carrega os nós até cada um (schema > Tabelas), e o filtro abre o caminho na árvore
  useEffect(() => {
    if (!dbHits || dbHits.busy) return;
    const want = new Map<string, { c: ConnectionConfig; path: string[] }>();
    for (const h of dbHits.hits) {
      const c = p.conns.find((x) => x.id === h.conn_id);
      if (!c) continue;
      for (let k = 1; k < h.path.length; k++) {
        const path = h.path.slice(0, k);
        want.set(nodeKey(c.id, path), { c, path });
      }
    }
    let n = 0;
    for (const [k, w] of want) {
      if (cache.has(k)) continue;
      if (++n > 40) break; // não abre a árvore inteira de uma vez
      load(w.c, w.path);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dbHits]);
  const tree: Tree = { kindF, cache, open, load, toggle, filter, hits, actions: p, openObj: setObjDlg, collapsed, toggleConn, copyTable: (conn, path) => setCopySrc({ conn, path }), flash, openObjs: p.openObjs ?? new Map() };

  // depois de executar: recarrega só os nós afetados que já foram carregados
  const objDone = (o: ObjTarget) => {
    if (o.action === "createSchema") return reset(o.conn.id, true);
    const tbl = [...o.base, "tables"];
    const sub: Partial<Record<ObjAction, string[]>> = {
      createTable: tbl, renameTable: tbl, dropTable: tbl, truncate: tbl, dropView: [...o.base, "views"],
      addColumn: [...tbl, o.table!, "columns"], renameColumn: [...tbl, o.table!, "columns"], dropColumn: [...tbl, o.table!, "columns"],
      createIndex: [...tbl, o.table!, "indexes"], dropIndex: [...tbl, o.table!, "indexes"],
    };
    const path = sub[o.action];
    if (path && cache.has(nodeKey(o.conn.id, path))) load(o.conn, path);
  };

  const saveFilter = async (c: ConnectionConfig, value: string) => {
    const properties = { ...c.properties };
    if (value) properties[SCHEMA_FILTER] = value; else delete properties[SCHEMA_FILTER];
    try {
      // sem senha: o backend mantém a do cofre
      await api.saveConnection({ ...c, properties });
      setEditFilter(null);
      reset(c.id, true);
      p.onConnChanged?.();
    } catch (e) { p.onError(e); }
  };

  return (
    <TreeCtx.Provider value={tree}>
      <div className="navigator">
        <div className="panel-head">
          <span>{t.connections}</span>
          <span>
            <button className="icon" title={t.collapseAll} disabled={p.connected.size === 0} onClick={collapseAll}>{"\uf066"}</button>
            <button className="icon" title={t.settings} onClick={() => setShowSettings(true)}>{"\uf013"}</button>
            <button className="icon" title={t.importDbeaver} onClick={p.onImport}>{"\uf019"}</button>
            <button className="icon" title={t.newConnection} onClick={p.onNew}>{"\uf067"}</button>
          </span>
        </div>
        {p.conns.length > 0 && (
          <div className="nav-filter">
            <label className="nf-box">
              <span className="nf-ic">{"\uf002"}</span>
              <input value={filterRaw} placeholder={t.navFilter} title={t.navFilter} spellCheck={false}
              onChange={(e) => setFilter(e.target.value)}
              onKeyDown={(e) => e.key === "Escape" && setFilter("")} />
              {dbHits?.busy && <Spinner size={12} />}
              {filterRaw && <button className="icon nf-clear" onClick={() => setFilter("")}>{"\uf00d"}</button>}
            </label>
            <button className="qo-hint" title={t.navQuickHint} onClick={() => window.dispatchEvent(new Event("rustql:quick-open"))}>
              {"\uf002"} <kbd>{binding("app.quickOpen")}</kbd>
            </button>
            <div className="nav-kinds">
              {(["all", "tables", "views", "routines"] as KindF[]).map((k) => (
                <button key={k} className={kindF === k ? "on" : ""} onClick={() => setKindF(k)}>{t.navKinds[k]}</button>
              ))}
            </div>
          </div>
        )}
        {p.conns.length === 0 && (
          <div className="pad">
            <p className="muted">{t.noConnections}</p>
            <button onClick={p.onImport}>{"\uf019"} {t.importDbeaver}</button>
          </div>
        )}
        {[...groups.values()].map((f) => renderFolder(f, f.name, 0))}
      </div>
      {showSettings && <SettingsDialog conns={p.conns} onConnsChanged={p.onConnChanged} onClose={() => setShowSettings(false)} />}
      {editFilter && (
        <SchemaFilterDialog conn={editFilter} onClose={() => setEditFilter(null)} onSave={(v) => saveFilter(editFilter, v)} />
      )}
      {copySrc && (
        <TransferDialog source={copySrc} conns={p.conns} connected={p.connected} onClose={() => setCopySrc(null)}
          onDone={(id) => reset(id, true)} />
      )}
      {objDlg && (
        <ObjectDialog target={objDlg} onClose={() => setObjDlg(null)} onDone={() => objDone(objDlg)}
          onOpenScript={p.onOpenScript && ((title, sql) => p.onOpenScript!(objDlg.conn, title, sql))} />
      )}
    </TreeCtx.Provider>
  );
}

/** pasta de conexões: subpastas (`Pai/Filha`) e as conexões dela */
interface FolderNode { name: string; conns: ConnectionConfig[]; kids: Map<string, FolderNode> }

function ConnNode({ c, onReset, onFilterEdit, ...p }: Props & {
  c: ConnectionConfig; onReset(id: string, keepOpen?: boolean): void; onFilterEdit(c: ConnectionConfig): void;
}) {
  const tree = useTree();
  const favs = useFavorites()[c.id] ?? [];
  const on = p.connected.has(c.id);
  const busy = p.connecting.has(c.id);
  const drv = p.drivers.find((d) => d.kind === c.driver);
  const sf = c.properties[SCHEMA_FILTER] ?? "";
  const title = [drv?.label, drv && !drv.available ? t.driverPending : null, p.connected.get(c.id), sf ? `${t.navSchemaFilterOn}: ${sf}` : null]
    .filter(Boolean).join(" - ");

  const [menu, setMenu] = useState<{ x: number; y: number; alignRight?: boolean } | null>(null);
  const tn = tint(c, useProfiles());
  // menu abre embaixo do botão, para a direita (por cima do editor, como o clique direito)
  const openMenu = (r: DOMRect) => setMenu(menu ? null : { x: r.left, y: r.bottom + 2 });

  // com filtro ativo, conexão recolhida volta a mostrar os resultados
  const open = !tree.collapsed.has(c.id) || !!tree.filter;

  // ao desconectar, a próxima conexão recarrega a árvore do zero
  useEffect(() => { if (!on) onReset(c.id); }, [on, c.id, onReset]);

  return (
    <div className={"conn-block" + tn.cls} style={tn.style}>
      <div
        className={"node conn" + (p.selected === c.id ? " sel" : "") + (tree.flash === c.id ? " reveal" : "")}
        data-key={c.id}
        onClick={() => { p.onSelect(c.id); if (on) tree.toggleConn(c.id); }}
        onDoubleClick={() => { if (!on && !busy) p.onToggleConnect(c); }}
        onContextMenu={(e) => { e.preventDefault(); p.onSelect(c.id); setMenu({ x: e.clientX, y: e.clientY }); }}
        title={title}
      >
        <span className={"caret" + (on ? " clickable" : "")} title={on ? (open ? t.collapse : t.expand) : undefined}
          onClick={(e) => { if (!on) return; e.stopPropagation(); tree.toggleConn(c.id); }}>
          {on ? (open ? "\uf107" : "\uf105") : " "}
        </span>
        {busy
          ? <span className="db-icon"><Spinner size={12} /></span>
          : <span className={"db-icon" + (on ? " on" : "")} title={on ? t.connected : t.disconnected}>
              {"\uf1c0"}{on && <span className="db-badge" />}
            </span>}
        <span className="name"><Highlight text={c.name} filter={tree.filter} /></span>
        {sf && <span className="flt" title={`${t.navSchemaFilterOn}: ${sf}`}>{"\uf0b0"}</span>}
        {busy
          ? <span className="connecting small">{t.connectingShort}</span>
          : <span className="muted small conn-drv">{drv?.label}</span>}
        {/* coluna fixa à direita: as bolinhas ficam alinhadas em todas as conexões */}
        <span className="pdot-slot"><ProfileDot conn={c} /></span>
        <button className={"icon more" + (menu ? " open" : "")} title={t.options}
          onClick={(e) => { e.stopPropagation(); openMenu(e.currentTarget.getBoundingClientRect()); }}>
          {"\uf141"}
        </button>
      </div>
      {menu && (
        <ConnMenu at={menu} onClose={() => setMenu(null)} items={[
          { label: t.navNewScript, icon: "\uf121", run: () => window.dispatchEvent(new CustomEvent("rustql:new-script", { detail: c.id })) },
          { label: busy ? t.connectingShort : on ? t.disconnect : t.connect, icon: on ? "\uf127" : "\uf0c1", disabled: busy, sep: true, run: () => p.onToggleConnect(c) },
          ...(on ? [{ label: t.refresh, icon: "\uf021", run: () => onReset(c.id, true) }] : []),
          ...(on && ddlSupported(c.driver) && c.driver !== "sqlite"
            ? [{ label: t.objNewSchema, icon: "\uf067", run: () => tree.openObj({ conn: c, action: "createSchema", schema: null, base: [] }) }] : []),
          { label: t.navSchemaFilter, icon: "\uf0b0", run: () => onFilterEdit(c) },
          { label: t.edit, icon: "\uf044", run: () => p.onEdit(c) },
          { label: t.remove, icon: "\uf1f8", danger: true, sep: true, run: () => p.onRemove(c) },
        ]} />
      )}
      {/* favoritas no topo da conexão (estrela no menu da tabela) */}
      {on && open && favs.filter((fp) => !tree.filter || fp[fp.length - 1].toLowerCase().includes(tree.filter)).map((fp) => {
        const name = fp[fp.length - 1];
        const sch = fp.length > 2 ? fp[0] : null;
        const isView = fp[fp.length - 2] === "views";
        return (
          <div key={fp.join("\u0000")} className="node fav-node" style={{ paddingLeft: 14 }} title={fp.join(" / ")}
            onClick={() => (!isView && isEntityPath(fp) && p.onOpenEntity && settings().tableClick === "entity" ? p.onOpenEntity(c, fp) : p.onViewData(c, fp))}
            onContextMenu={(e) => { e.preventDefault(); toggleFavorite(c.id, fp); }}>
            <span className="caret"> </span>
            <span className="fav-star">{"\uf005"}</span>
            <span className="name">{sch && <span className="muted">{sch}.</span>}<Highlight text={name} filter={tree.filter} /></span>
            <button className="icon more" title={t.favRemove} onClick={(e) => { e.stopPropagation(); toggleFavorite(c.id, fp); }}>{"\uf00d"}</button>
          </div>
        );
      })}
      {on && open && <ObjectTree conn={c} path={[]} depth={1} shown={!tree.filter || c.name.toLowerCase().includes(tree.filter)} />}
    </div>
  );
}

/** `shown`: um ancestral casa com o filtro, então o ramo aparece inteiro. */
function ObjectTree({ conn, path, depth, shown }: { conn: ConnectionConfig; path: string[]; depth: number; shown: boolean }) {
  const tree = useTree();
  const { actions, filter } = tree;
  const favs = useFavorites();
  const [menu, setMenu] = useState<{ key: string; x: number; y: number; items: MenuItem[] } | null>(null);
  const menuItems = (kind: string, p: string[], isData: boolean, isEntity: boolean, hasDdl: boolean): MenuItem[] => {
    const obj = objItems(conn, kind, p, tree.openObj);
    return [
      ...(isEntity ? [{ label: t.navOpen, icon: "\uf2d0", run: () => actions.onOpenEntity!(conn, p) }] : []),
      ...(isData ? [{ label: t.viewData, icon: "\uf0ce", run: () => actions.onViewData(conn, p) }] : []),
      ...(hasDdl ? [{ label: t.showDdl, icon: "\uf121", run: () => actions.onDdl(conn, p) }] : []),
      ...(isData && (kind === "table" || kind === "view") ? [{ label: t.trMenu, icon: "\uf019", run: () => tree.copyTable(conn, p) }] : []),
      ...(isData && (kind === "table" || kind === "view")
        ? [{ label: isFavorite(favs, conn.id, p) ? t.favRemove : t.favAdd, icon: "\uf005", run: () => toggleFavorite(conn.id, p) }] : []),
      ...(kind === "table" && isEntityPath(p) ? [{ label: t.erdMenu, icon: "\uf1e0", run: () => window.dispatchEvent(new CustomEvent("rustql:erd", { detail: { connId: conn.id, base: splitPath(conn, p).base, focus: p } })) }] : []),
      ...(kind === "schema" || (kind === "database" && conn.driver !== "mssql") || (conn.driver === "sqlite" && kind === "folder" && p[p.length - 1] === "tables")
        ? [{ label: t.erdMenuSchema, icon: "\uf1e0", run: () => window.dispatchEvent(new CustomEvent("rustql:erd", { detail: { connId: conn.id, base: splitPath(conn, p).base, focus: null } })) }] : []),
      ...obj.create.map((it, i) => ({ ...it, sep: i === 0 && (isData || hasDdl) })),
      ...(isData || hasDdl || kind === "schema" || kind === "database" ? [{
        label: t.copyName, icon: "\uf0c5", sep: true,
        run: () => { writeText(kind === "schema" || kind === "database" ? p[0] : qualifiedName(conn.driver, p, conn.properties)).catch(() => {}); },
      }] : []),
      ...obj.danger.map((it, i) => ({ ...it, danger: true, sep: i === 0 })),
    ];
  };
  const k = nodeKey(conn.id, path);
  const items = tree.cache.get(k);
  const missing = items === undefined;

  useEffect(() => {
    if (missing) tree.load(conn, path);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [missing, k]);

  if (items === undefined || items === "loading") {
    return <div className="node muted" style={{ paddingLeft: depth * 14 }}>...</div>;
  }
  if (!Array.isArray(items)) {
    // erro fica visível no próprio nó, com opção de tentar de novo
    return (
      <div className="node node-error" style={{ paddingLeft: depth * 14 }} title={items.error}
        onClick={() => tree.load(conn, path)}>
        {"\uf071"} {items.error} <span className="muted">({t.retry})</span>
      </div>
    );
  }

  if (items.length === 0 && !filter) {
    return <div className="node muted" style={{ paddingLeft: depth * 14 }}>({t.empty})</div>;
  }

  return (
    <>
      {items.map((o) => {
        const p = [...path, o.name];
        const ok = nodeKey(conn.id, p);
        const match = !!filter && label(o).toLowerCase().includes(filter);
        const hit = tree.hits.has(ok);
        if (filter && !shown && !match && !hit) return null;
        // filtro por tipo: esconde as pastas de categoria que não são do tipo escolhido
        if (tree.kindF !== "all" && o.kind === "folder" && CAT_FOLDERS.has(o.name) && !KIND_FOLDERS[tree.kindF].includes(o.name)) return null;
        // com filtro, ramos que contêm resultado ficam abertos
        const isOpen = tree.open.has(ok) || (!!filter && hit);
        const isData = o.kind === "table" || o.kind === "view";
        const isEntity = isData && isEntityPath(p) && !!actions.onOpenEntity;
        const hasDdl = ["table", "view", "function", "procedure", "sequence"].includes(o.kind);
        const hasMenu = isData || hasDdl || menuItems(o.kind, p, false, false, false).length > 0;
        return (
          <div key={o.name}>
            <div
              className={"node" + (menu?.key === ok ? " sel" : "") + (tree.flash === ok ? " reveal" : "")}
              data-key={ok}
              style={{ paddingLeft: depth * 14 }}
              onClick={() => {
                // tabela/view: um clique abre os dados numa aba; o resto expande. Expandir tabela só pelo ">"
                if (isEntity && settings().tableClick === "entity") actions.onOpenEntity!(conn, p);
                else if (isData) actions.onViewData(conn, p);
                else if (o.has_children) tree.toggle(ok);
              }}
              onContextMenu={(e) => {
                if (!hasMenu) return;
                e.preventDefault();
                setMenu({ key: ok, x: e.clientX, y: e.clientY, items: menuItems(o.kind, p, isData, isEntity, hasDdl) });
              }}
            >
              <span className={"caret" + (o.has_children ? " clickable" : "")}
                onClick={(e) => { if (!o.has_children) return; e.stopPropagation(); tree.toggle(ok); }}>
                {o.has_children ? (isOpen ? "\uf107" : "\uf105") : " "}
              </span>
              <span className="kind">{KIND_ICON[o.kind] ?? "\uf15b"}</span>
              <span className="name"><Highlight text={label(o)} filter={filter} /></span>
              {isData && isFavorite(favs, conn.id, p) && <span className="fav-star small" title={t.favOn}>{"\uf005"}</span>}
              {o.detail && <span className="muted small detail">{o.detail}</span>}
              {tree.openObjs.has(ok) && (
                <span className={"open-dot" + (tree.openObjs.get(ok) ? " cur" : "")} title={t.navOpenInTab} />
              )}
              {hasMenu && (
                <button className={"icon more" + (menu?.key === ok ? " open" : "")} title={t.options}
                  onClick={(e) => {
                    e.stopPropagation();
                    const r = e.currentTarget.getBoundingClientRect();
                    setMenu(menu?.key === ok ? null : { key: ok, x: r.left, y: r.bottom + 2, items: menuItems(o.kind, p, isData, isEntity, hasDdl) });
                  }}>
                  {"\uf141"}
                </button>
              )}
            </div>
            {o.has_children && isOpen && <ObjectTree conn={conn} path={p} depth={depth + 1} shown={shown || match} />}
          </div>
        );
      })}
      {menu && <ConnMenu at={menu} items={menu.items} onClose={() => setMenu(null)} />}
    </>
  );
}

function SchemaFilterDialog({ conn, onClose, onSave }: { conn: ConnectionConfig; onClose(): void; onSave(v: string): void }) {
  const [v, setV] = useState(conn.properties[SCHEMA_FILTER] ?? "");
  const clean = v.split(",").map((s) => s.trim()).filter(Boolean).join(",");
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <form className="dialog narrow" onSubmit={(e) => { e.preventDefault(); onSave(clean); }}>
        <h3>{t.navSchemaFilter}: {conn.name}</h3>
        <label>
          {t.navSchemaFilterHint}
          <input autoFocus value={v} spellCheck={false} placeholder="APP*,WEBSITE"
            onChange={(e) => setV(e.target.value)} onKeyDown={(e) => e.key === "Escape" && onClose()} />
        </label>
        <div className="buttons">
          <button type="button" onClick={onClose}>{t.cancel}</button>
          <button type="submit" className="primary">{t.save}</button>
        </div>
      </form>
    </div>
  );
}

export interface MenuItem { label: string; icon: string; run(): void; disabled?: boolean; danger?: boolean; sep?: boolean }

/** Menu "..." da conexão: fecha com Esc, clique fora ou ao escolher. */
export function ConnMenu({ at, items, onClose }: { at: { x: number; y: number; alignRight?: boolean }; items: MenuItem[]; onClose(): void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const el = ref.current!;
    const w = el.offsetWidth, h = el.offsetHeight;
    let left = at.alignRight ? at.x - w : at.x;
    let top = at.y;
    left = Math.max(4, Math.min(left, window.innerWidth - w - 4));
    if (top + h > window.innerHeight - 4) top = Math.max(4, at.y - h - 4);
    setPos({ left, top });
  }, [at]);
  useEffect(() => {
    const down = (e: MouseEvent) => { if (!ref.current?.contains(e.target as Node)) onClose(); };
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") onClose(); };
    window.addEventListener("mousedown", down, true);
    window.addEventListener("keydown", key);
    window.addEventListener("blur", onClose);
    return () => {
      window.removeEventListener("mousedown", down, true);
      window.removeEventListener("keydown", key);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);
  return (
    <div ref={ref} className="menu" style={pos ?? { left: -9999, top: -9999 }} onClick={(e) => e.stopPropagation()}>
      {items.map((it) => (
        <div key={it.label}>
          {it.sep && <div className="menu-sep" />}
          <button className={"menu-item" + (it.danger ? " danger" : "")} disabled={it.disabled}
            onClick={() => { onClose(); it.run(); }}>
            <span className="menu-icon">{it.icon}</span>{it.label}
          </button>
        </div>
      ))}
    </div>
  );
}

/** Itens de criar/renomear/excluir conforme o nó (só bancos com gerador de DDL). */
function objItems(conn: ConnectionConfig, kind: string, path: string[], open: (o: ObjTarget) => void): { create: MenuItem[]; danger: MenuItem[] } {
  const out = { create: [] as MenuItem[], danger: [] as MenuItem[] };
  if (!ddlSupported(conn.driver)) return out;
  const { schema, base, rest } = splitPath(conn, path);
  const go = (action: ObjAction, extra: Partial<ObjTarget> = {}) => () => open({ conn, action, schema, base, ...extra });
  const [f, tb, sub, leaf] = rest;
  const n = rest.length;
  // schema/banco e a pasta "tables"
  if ((n === 0 && (kind === "schema" || kind === "database")) || (n === 1 && f === "tables" && kind === "folder")) {
    out.create.push({ label: t.objNewTable, icon: "\uf067", run: go("createTable") });
  }
  if (n === 2 && f === "tables" && kind === "table") {
    out.create.push(
      { label: t.objRename, icon: "\uf044", run: go("renameTable", { table: tb }) },
      { label: t.objNewColumn, icon: "\uf067", run: go("addColumn", { table: tb }) },
      { label: t.objNewIndex, icon: "\uf0cb", run: go("createIndex", { table: tb }) },
    );
    out.danger.push(
      { label: t.objTruncate, icon: "\uf12d", run: go("truncate", { table: tb }) },
      { label: t.objDrop, icon: "\uf1f8", run: go("dropTable", { table: tb }) },
    );
  }
  if (n === 2 && f === "views" && kind === "view") out.danger.push({ label: t.objDrop, icon: "\uf1f8", run: go("dropView", { table: tb }) });
  if (n === 3 && f === "tables" && kind === "folder") {
    if (sub === "columns") out.create.push({ label: t.objNewColumn, icon: "\uf067", run: go("addColumn", { table: tb }) });
    if (sub === "indexes") out.create.push({ label: t.objNewIndex, icon: "\uf067", run: go("createIndex", { table: tb }) });
  }
  if (n === 4 && f === "tables" && sub === "columns" && kind === "column") {
    out.create.push({ label: t.objRenameColumn, icon: "\uf044", run: go("renameColumn", { table: tb, column: leaf }) });
    out.danger.push({ label: t.objDropColumn, icon: "\uf1f8", run: go("dropColumn", { table: tb, column: leaf }) });
  }
  if (n === 4 && f === "tables" && sub === "indexes" && kind === "index") {
    out.danger.push({ label: t.objDropIndex, icon: "\uf1f8", run: go("dropIndex", { table: tb, index: leaf }) });
  }
  return out;
}
