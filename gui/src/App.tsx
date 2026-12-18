import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import ErdView from "./components/ErdView";
import { moveScriptConn, scriptConn, setScriptConn } from "./scriptConn";
import TabStrip from "./components/TabStrip";
import { api, ConnectionConfig, DriverInfo, PASSWORD_REQUIRED, qualifiedName, UNREACHABLE } from "./api";
import { unreachableText } from "./errors";
import Navigator from "./components/Navigator";
import QuickOpen, { type Hit } from "./components/QuickOpen";
import DataTab from "./components/DataTab";
import ScriptsPanel from "./components/ScriptsPanel";
import ScriptPicker from "./components/ScriptPicker";
import { Logo } from "./components/Logo";
import { ResizeEdges, TitleBar, WindowControls } from "./components/WindowFrame";
import { restartApp } from "./windowChrome";
import { settings, subscribe as onSettings } from "./settings";
import EntityEditor from "./components/EntityEditor";
import ConnectionDialog from "./components/ConnectionDialog";
import PasswordPrompt from "./components/PasswordPrompt";
import SshPrompt, { isHostKey, SSH_PASSWORD_REQUIRED, trustHostKey } from "./components/SshPrompt";
import SqlEditor, { dropEditorState } from "./components/SqlEditor";
import { ask, ConfirmHost, inform } from "./components/Confirm";
import { t } from "./i18n";
import { initProfiles, profileOf, useProfiles } from "./profiles";
import { HomeRecent } from "./components/StatusExtras";
import { binding, flashKey, match, useKeymap, withKey } from "./keymap";
import { ChangelogOnNewVersion, fmt, gridPendingTotal, pendingTabs, updateApi, UpdatePill, useUpdate } from "./Update";
import { TabIdContext } from "./tabctx";
import CtxMenu, { type MenuEntry } from "./grid/CtxMenu";
import { listen } from "@tauri-apps/api/event";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { ProfileDot } from "./components/ProfileEditor";
import { toast } from "./components/Toast";
import { splitPath } from "./objects/api";
import Spinner from "./components/Spinner";
import { loadSession, saveSession } from "./session";

interface ScriptTab { id: number; title: string; connId: string | null; text: string; savedText: string; path?: string; autorun: boolean; entity?: string[]; dataOf?: string; data?: { path: string[]; where: string; orderBy: string }; erd?: { base: string[]; focus: string[] | null } }

// id único mesmo após hot-reload (o contador do módulo reinicia, o timestamp não)
let tabSeq = 0;
const newTab = (connId: string | null, title?: string, text = "", autorun = false): ScriptTab => {
  tabSeq++;
  return { id: Date.now() * 1000 + tabSeq, title: title ?? `Script-${tabSeq}`, connId, text, savedText: text, autorun };
};

const SIDE_DEFAULT = 300;
/** quantas abas ficam montadas em segundo plano (memória de resultados grandes) */
const ALIVE_MAX = 20;

// erros de login de cada banco (PG 28P01, MySQL 1045, SQL Server 18456, IBM i SQL30082/CPF22E2)
const isAuthError = (m: string) =>
  /28P01|password authentication|access denied|\b1045\b|login failed|18456|SQL30082|CPF22E[2-9]|senha|password (is )?(incorrect|invalid|not correct)|invalid password|not authorized/i.test(m);

export default function App() {
  const [drivers, setDrivers] = useState<DriverInfo[]>([]);
  const [conns, setConns] = useState<ConnectionConfig[]>([]);
  const [connected, setConnected] = useState<Map<string, string>>(new Map());
  const [connecting, setConnecting] = useState<Set<string>>(new Set());
  const [selected, setSelected] = useState<string | null>(null);
  const [editing, setEditing] = useState<ConnectionConfig | "new" | null>(null);
  const [asking, setAsking] = useState<{ conn: ConnectionConfig; error: string | null } | null>(null);
  // senha do túnel SSH (guarda a senha do banco já digitada)
  const [askingSsh, setAskingSsh] = useState<{ conn: ConnectionConfig; error: string | null; password?: string } | null>(null);
  const [tabs, setTabs] = useState<ScriptTab[]>([]); // começa na tela inicial
  const [active, setActive] = useState<number>(-1);
  const [status, setStatusText] = useState("");
  // conexão a que o aviso da barra se refere: trocar para aba de outra conexão limpa o aviso
  const [statusConn, setStatusConn] = useState<string | null>(null);
  const setStatus = (text: string, conn?: string | null) => { setStatusText(text); setStatusConn(conn ?? null); };
  const [sideW, setSideW] = useState(() => Number(localStorage.getItem("sideW")) || SIDE_DEFAULT);
  const saveSideW = (w: number) => {
    const v = Math.round(Math.min(Math.max(w, 200), window.innerWidth * 0.6));
    setSideW(v);
    localStorage.setItem("sideW", String(v));
  };
  // arrasta a divisória entre o navegador e o editor
  const startResize = (e: React.MouseEvent) => {
    e.preventDefault();
    const x0 = e.clientX, w0 = sideW;
    // resizing-side: só a divisória lateral acende (o painel de valor e as colunas usam só "resizing")
    document.body.classList.add("resizing", "resizing-side");
    const move = (ev: MouseEvent) => saveSideW(w0 + ev.clientX - x0);
    const up = () => {
      document.body.classList.remove("resizing", "resizing-side");
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  const reload = useCallback(async () => setConns(await api.listConnections()), []);

  useEffect(() => {
    api.listDrivers().then(setDrivers);
    // perfis antes das conexões: a primeira vez migra os tipos antigos e muda as conexões
    initProfiles().catch((e) => setStatus(String(e))).finally(() => reload().then(restore));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reload]);

  // sessão: reabre abas e textos e reconecta em silêncio (sem pedir senha nem mostrar erro)
  const restored = useRef(false);
  const restore = async () => {
    if (restored.current) return;
    restored.current = true;
    const s = loadSession();
    if (!s) return;
    const list = await api.listConnections();
    const ids = new Set(list.map((c) => c.id));
    const ts: ScriptTab[] = s.tabs
      .filter((x) => !(x.data || x.entity || x.erd) || (x.connId && ids.has(x.connId)))
      .map((x) => ({ ...x, connId: x.connId && ids.has(x.connId) ? x.connId : null, autorun: false }));
    for (const x of ts) { const n = /^Script-(\d+)$/.exec(x.title); if (n) tabSeq = Math.max(tabSeq, Number(n[1])); }
    if (ts.length) {
      setTabs(ts);
      setActive(ts.some((x) => x.id === s.active) ? s.active : ts[ts.length - 1].id);
    }
    for (const id of s.connected) {
      const c = list.find((k) => k.id === id);
      if (!c) continue;
      setConnecting((x) => new Set(x).add(c.id));
      setStatus(`${t.connecting} ${c.name}...`);
      try {
        const r = await api.connect(c.id);
        setConnected((m) => new Map(m).set(c.id, r.version));
      } catch { /* sem senha guardada, fora da VPN...: fica desconectada */ }
      finally { setConnecting((x) => { const n = new Set(x); n.delete(c.id); return n; }); }
    }
    setStatus("");
  };

  // trocou de aba: o foco vai para o conteúdo dela (grid na aba de dados, texto no editor)
  useEffect(() => {
    if (active < 0) return;
    let tries = 0, h = 0;
    const go = () => {
      const a = document.activeElement as HTMLElement | null;
      // já está num campo/diálogo de propósito: não mexe
      if (a && a !== document.body && (a.closest(".overlay") || a.closest(".main .editor"))) return;
      const pane = document.querySelector(".main .tab-pane.on");
      const data = pane?.querySelector(".data-tab");
      // aba de dados: o grid (espera a consulta chegar); editor: o texto
      const el = data ? data.querySelector<HTMLElement>(".grid-wrap") : pane?.querySelector<HTMLElement>(".editor .cm-content") ?? pane?.querySelector<HTMLElement>(".grid-wrap");
      if (el) el.focus({ preventScroll: true });
      else if (tries++ < 60) h = requestAnimationFrame(go);
    };
    h = requestAnimationFrame(() => { h = requestAnimationFrame(go); });
    return () => cancelAnimationFrame(h);
  }, [active]);

  // grava a sessão a cada mudança (com atraso) e ao fechar a janela
  const sessRef = useRef({ tabs, active, connected });
  sessRef.current = { tabs, active, connected };
  useEffect(() => {
    if (!restored.current) return;
    const h = setTimeout(() => saveSession(tabs, active, [...connected.keys()]), 600);
    return () => clearTimeout(h);
  }, [tabs, active, connected]);
  useEffect(() => {
    const h = () => { if (restored.current) { const s = sessRef.current; saveSession(s.tabs, s.active, [...s.connected.keys()]); } };
    window.addEventListener("beforeunload", h);
    window.addEventListener("blur", h);
    const iv = setInterval(h, 5000); // cursor também (muda sem re-render)
    return () => { window.removeEventListener("beforeunload", h); window.removeEventListener("blur", h); clearInterval(iv); };
  }, []);

  // ---- reordenar abas arrastando (mouse, sem drag-and-drop do HTML: o webview do Tauri o intercepta) ----
  const [dragTab, setDragTab] = useState<number | null>(null);
  const startTabDrag = (e: React.MouseEvent, id: number) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest("button")) return;
    const x0 = e.clientX;
    let on = false;
    const strip = (e.currentTarget as HTMLElement).parentElement;
    const move = (ev: MouseEvent) => {
      if (!on) {
        if (Math.abs(ev.clientX - x0) < 6) return;
        on = true;
        setDragTab(id);
        document.body.classList.add("tab-drag");
      }
      // perto das bordas da faixa: rola para continuar arrastando
      if (strip) {
        const r = strip.getBoundingClientRect();
        if (ev.clientX < r.left + 24) strip.scrollLeft -= 12;
        else if (ev.clientX > r.right - 24) strip.scrollLeft += 12;
      }
      const over = (document.elementFromPoint(ev.clientX, ev.clientY) as HTMLElement | null)?.closest<HTMLElement>(".tab[data-tid]");
      const to = over ? Number(over.dataset.tid) : NaN;
      if (!over || to === id) return;
      // só troca depois de passar da metade da aba alvo (evita ficar pulando)
      const r = over.getBoundingClientRect();
      setTabs((ts) => {
        const from = ts.findIndex((k) => k.id === id), at = ts.findIndex((k) => k.id === to);
        if (from < 0 || at < 0) return ts;
        const mid = r.left + r.width / 2;
        if ((at > from && ev.clientX < mid) || (at < from && ev.clientX > mid)) return ts;
        const next = ts.slice();
        const [m] = next.splice(from, 1);
        next.splice(at, 0, m);
        return next;
      });
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      document.body.classList.remove("tab-drag");
      setDragTab(null);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  // aviso na barra de status vindo de outros componentes (ex.: arquivo aberto como cópia)
  useEffect(() => {
    const h = (e: Event) => setStatus((e as CustomEvent<string>).detail);
    window.addEventListener("rustql:status", h);
    return () => window.removeEventListener("rustql:status", h);
  }, []);

  const fail = (e: unknown) => {
    const msg = String(e);
    if (msg.startsWith(UNREACHABLE)) return showUnreachable(msg, null);
    setStatus(msg);
  };

  // servidor fora de alcance: aviso no centro, não só na barra de status
  const showUnreachable = (msg: string, c: ConnectionConfig | null) => {
    // UNREACHABLE|host:porta|detalhe: mostra onde tentou e o motivo (recusada, tempo, DNS); SSH ou banco
    const text = unreachableText(msg, c);
    const name = c?.name ?? msg.split("|")[1];
    setStatus(`${t.connectFailed}: ${name} - ${text}`, c?.id);
    inform(`${t.connectFailed}: ${name}\n\n${text}`);
  };

  // tentativa de conexão em andamento por conexão: Cancelar no diálogo de senha avança o
  // número e o resultado da tentativa antiga é ignorado (se ela conectar, desconecta)
  const connGen = useRef(new Map<string, number>());
  const cancelConnect = (id: string) => {
    connGen.current.set(id, (connGen.current.get(id) ?? 0) + 1);
    setConnecting((s) => { const n = new Set(s); n.delete(id); return n; });
    setStatus("");
  };
  const doConnect = async (c: ConnectionConfig, password?: string, remember?: boolean, ssh?: { password?: string; trust?: string }) => {
    const gen = (connGen.current.get(c.id) ?? 0) + 1;
    connGen.current.set(c.id, gen);
    const stale = () => connGen.current.get(c.id) !== gen;
    setConnecting((s) => new Set(s).add(c.id));
    setStatus(`${t.connecting} ${c.name}...`);
    try {
      const r = await api.connect(c.id, password, remember, ssh?.password, ssh?.trust);
      if (stale()) { api.disconnect(c.id).catch(() => {}); return; }
      setAskingSsh(null);
      setConnected((m) => new Map(m).set(c.id, r.version));
      setAsking(null);
      setStatus("");
      // abas sem conexão passam a usar esta
      setTabs((ts) => ts.map((x) => (x.connId ? x : { ...x, connId: c.id })));
      if (remember) reload();
    } catch (e) {
      if (stale()) return;
      const msg = String(e);
      // túnel SSH: servidor novo, senha SSH, erro com a senha digitada
      if (isHostKey(msg)) {
        setAsking(null); setAskingSsh(null);
        const fp = await trustHostKey(msg);
        if (fp) await doConnect(c, password, remember, { ...ssh, trust: fp });
        return;
      }
      if (msg === SSH_PASSWORD_REQUIRED) { setStatus(""); setAsking(null); setAskingSsh({ conn: c, error: null, password }); return; }
      if (msg.startsWith("SSH")) {
        if (ssh?.password !== undefined) return setAskingSsh({ conn: c, error: msg, password });
        setAsking(null); setStatus(msg, c.id); inform(`${t.connectFailed}: ${c.name}\n\n${msg}`);
        return;
      }
      setAskingSsh(null);
      if (msg === PASSWORD_REQUIRED) { setStatus(""); setAsking({ conn: c, error: null }); }
      else if (msg.startsWith(UNREACHABLE)) { setAsking(null); showUnreachable(msg, c); }
      else if (password !== undefined) setAsking({ conn: c, error: msg });
      // senha guardada não serve mais (trocaram a senha): pede de novo
      else if (isAuthError(msg)) { setStatus(""); setAsking({ conn: c, error: msg }); }
      else { setStatus(msg, c.id); inform(`${t.connectFailed}: ${c.name}\n\n${msg}`); }
    } finally {
      if (!stale()) setConnecting((s) => { const n = new Set(s); n.delete(c.id); return n; });
    }
  };

  // clique direito na conexão > Novo script SQL: aba nova já nela (conecta se estiver fechada)
  useEffect(() => {
    const h = (e: Event) => {
      const c = conns.find((x) => x.id === (e as CustomEvent<string>).detail);
      if (!c) return;
      setSelected(c.id);
      openTab(newTab(c.id));
      if (!connected.has(c.id) && !connecting.has(c.id)) doConnect(c);
    };
    window.addEventListener("rustql:new-script", h);
    return () => window.removeEventListener("rustql:new-script", h);
  });

  // diagrama ER (menu da árvore): de uma tabela ou do schema inteiro
  useEffect(() => {
    const h = (e: Event) => {
      const d = (e as CustomEvent<{ connId: string; base: string[]; focus: string[] | null }>).detail;
      const c = conns.find((x) => x.id === d.connId);
      if (!c) return;
      const key = `${c.id}|${d.base.join(".")}|${d.focus?.join(".") ?? ""}`;
      const same = tabs.find((x) => x.erd && `${x.connId}|${x.erd.base.join(".")}|${x.erd.focus?.join(".") ?? ""}` === key);
      if (same) return setActive(same.id);
      const name = d.focus ? d.focus[d.focus.length - 1] : d.base[0] ?? c.name;
      openTab({ ...newTab(c.id, `\uf1e0 ${name}`), erd: { base: d.base, focus: d.focus } });
    };
    window.addEventListener("rustql:erd", h);
    return () => window.removeEventListener("rustql:erd", h);
  });

  // pedido de conexão vindo do editor/aba de dados (executar com a conexão fechada)
  useEffect(() => {
    const h = (e: Event) => {
      const id = (e as CustomEvent<string>).detail;
      const c = conns.find((x) => x.id === id);
      if (c && !connected.has(c.id) && !connecting.has(c.id)) doConnect(c);
    };
    window.addEventListener("rustql:connect", h);
    return () => window.removeEventListener("rustql:connect", h);
  });

  // transação aberta pelo usuário: pergunta Commit / Rollback / Cancelar. `false` = não seguir
  const [txAsk, setTxAsk] = useState<{ name: string; resolve(v: "commit" | "rollback" | null): void } | null>(null);
  const settleTx = async (connId: string): Promise<boolean> => {
    let open: boolean | null = null;
    try { open = await api.txPending(connId); } catch { return true; }
    if (!open) return true;
    const name = conns.find((x) => x.id === connId)?.name ?? "";
    const choice = await new Promise<"commit" | "rollback" | null>((resolve) => setTxAsk({ name, resolve }));
    setTxAsk(null);
    if (!choice) return false;
    try { await api.txFinish(connId, choice === "commit"); return true; } catch (e) { fail(e); return false; }
  };

  // Linux: o botão do meio cola a seleção primária. Fora de um campo de texto (fechar
  // aba, rolar...) ele não pode colar nada no editor que ganhar o foco em seguida
  useEffect(() => {
    let stray = 0;
    const editable = (t: EventTarget | null) => {
      const el = t as HTMLElement | null;
      return !!el && (el.isContentEditable || !!el.closest?.("input, textarea, [contenteditable], .cm-editor"));
    };
    const down = (e: MouseEvent) => {
      if (e.button !== 1 || editable(e.target)) return;
      e.preventDefault();
      stray = Date.now();
    };
    const up = (e: MouseEvent) => { if (e.button === 1 && !editable(e.target)) e.preventDefault(); };
    // a colagem chega logo depois do clique, já no editor que ficou com o foco
    const paste = (e: ClipboardEvent) => {
      if (Date.now() - stray < 600) { e.preventDefault(); e.stopPropagation(); }
    };
    window.addEventListener("mousedown", down, true);
    window.addEventListener("mouseup", up, true);
    window.addEventListener("paste", paste, true);
    return () => {
      window.removeEventListener("mousedown", down, true);
      window.removeEventListener("mouseup", up, true);
      window.removeEventListener("paste", paste, true);
    };
  }, []);

  // Ctrl+A fora de campo de texto (e não tratado pelo grid/editor) não seleciona a tela inteira
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (e.defaultPrevented || !(e.ctrlKey || e.metaKey) || e.altKey || e.key.toLowerCase() !== "a") return;
      const el = e.target as HTMLElement | null;
      if (el && (el.isContentEditable || el.closest("input, textarea, [contenteditable]"))) return;
      e.preventDefault();
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, []);

  const toggleConnect = async (c: ConnectionConfig) => {
    if (!connected.has(c.id)) return doConnect(c);
    if (!(await settleTx(c.id))) return;
    try {
      await api.disconnect(c.id);
      setConnected((m) => { const n = new Map(m); n.delete(c.id); return n; });
      unloadConn(c.id);
    } catch (e) { fail(e); }
  };

  const remove = async (c: ConnectionConfig) => {
    if (!(await ask(`${t.confirmRemove} "${c.name}"?`, true))) return;
    try {
      await api.deleteConnection(c.id);
      setConnected((m) => { const n = new Map(m); n.delete(c.id); return n; });
      await reload();
    } catch (e) { fail(e); }
  };

  const openTab = (tab: ScriptTab) => {
    setTabs((ts) => [...ts, tab]);
    setActive(tab.id);
  };

  const viewData = (c: ConnectionConfig, path: string[], where = "") => {
    const name = qualifiedName(c.driver, path, c.properties);
    // uma aba de dados por tabela (e por filtro inicial): clicar de novo só ativa a aba
    const key = `${c.id}\u0000${path.join("\u0000")}\u0000${where}`;
    const same = tabs.find((x) => x.dataOf === key);
    if (same) return setActive(same.id);
    const title = path[path.length - 1];
    openTab({ ...newTab(c.id, title, `SELECT * FROM ${name}`), dataOf: key, data: { path, where, orderBy: "" } });
  };
  // FK no grid: abre a tabela referenciada já filtrada
  const viewDataRef = useRef(viewData);
  viewDataRef.current = viewData;
  const openEntityRef = useRef<(c: ConnectionConfig, path: string[]) => void>(() => {});
  useEffect(() => {
    const h = (e: Event) => {
      const d = (e as CustomEvent<{ connId: string; path: string[]; where: string }>).detail;
      const c = conns.find((x) => x.id === d.connId);
      if (c) viewDataRef.current(c, d.path, d.where);
    };
    // Ctrl+clique no editor: abre como o clique na tabela do navegador
    const o = (e: Event) => {
      const d = (e as CustomEvent<{ connId: string; path: string[] }>).detail;
      const c = conns.find((x) => x.id === d.connId);
      if (!c) return;
      if (settings().tableClick === "entity") openEntityRef.current(c, d.path); else viewDataRef.current(c, d.path);
    };
    window.addEventListener("rustql:open-data", h);
    window.addEventListener("rustql:open-object", o);
    return () => { window.removeEventListener("rustql:open-data", h); window.removeEventListener("rustql:open-object", o); };
  }, [conns]);

  // código (DDL) sendo carregado: chave conexão + caminho -> nome. Indicador na árvore e na barra de status;
  // clique repetido no mesmo objeto enquanto carrega não dispara outra consulta
  const ddlRun = useRef(new Map<string, string>());
  const [ddlBusy, setDdlBusy] = useState<Map<string, string>>(new Map());
  const showDdl = async (c: ConnectionConfig, path: string[]) => {
    const k = [c.id, ...path].join("\u0000");
    if (ddlRun.current.has(k)) return;
    ddlRun.current.set(k, path[path.length - 1]);
    setDdlBusy(new Map(ddlRun.current));
    try {
      openTab(newTab(c.id, `${path[path.length - 1]} [DDL]`, await api.ddl(c.id, path)));
    } catch (e) { fail(e); }
    finally {
      ddlRun.current.delete(k);
      setDdlBusy(new Map(ddlRun.current));
    }
  };
  const busyObjs = useMemo(() => new Set(ddlBusy.keys()), [ddlBusy]);

  // atalhos gerais (Configurações > Atalhos); Ctrl+K: busca de tabelas em todas as conexões abertas
  const [quick, setQuick] = useState(false);
  const [picker, setPicker] = useState(false);
  const profs = useProfiles();
  // moldura do perfil: a aba ativa "abre" a borda de cima do painel (aba e moldura viram uma peça só).
  // Mede a aba e passa a posição para o CSS (--fj-l/--fj-w); sem perfil ou sem moldura, desliga.
  const mainRef = useRef<HTMLElement>(null);
  const [, bumpSet] = useState(0);
  useEffect(() => onSettings(() => bumpSet((n) => n + 1)), []);
  useLayoutEffect(() => {
    const main = mainRef.current;
    if (!main) return;
    const place = () => {
      const tab = main.querySelector<HTMLElement>(`.tabs [data-tid="${active}"]`);
      const col = tab?.querySelector<HTMLElement>(".tab-bar")?.dataset.pc;
      const on = !!tab && !!col && document.documentElement.classList.contains("tint-frame");
      main.classList.toggle("frame-join", on);
      if (!on) return;
      const m = main.getBoundingClientRect(), r = tab!.getBoundingClientRect();
      const box = tab!.parentElement!.getBoundingClientRect();
      // aba rolada para fora da faixa: moldura fechada. A borda direita (1px cinza) fica fora das
      // laterais vermelhas (box-shadow inset): sem descontá-la a abertura passa 1px da aba
      const bR = parseFloat(getComputedStyle(tab!).borderRightWidth) || 0;
      const l = Math.round(Math.max(r.left, box.left) - m.left), rr = Math.round(Math.min(r.right - bR, box.right) - m.left);
      main.style.setProperty("--fj-pc", col!);
      main.style.setProperty("--fj-l", `${l}px`);
      main.style.setProperty("--fj-w", `${Math.max(0, rr - l)}px`);
    };
    place();
    const scroller = main.querySelector(".tabs-scroll");
    scroller?.addEventListener("scroll", place);
    window.addEventListener("resize", place);
    const ro = new ResizeObserver(place);
    ro.observe(main);
    return () => { scroller?.removeEventListener("scroll", place); window.removeEventListener("resize", place); ro.disconnect(); };
  });
  // abre um .sql da pasta de scripts (ou ativa a aba onde já está)
  const openScriptFile = (f: { name: string; path: string; text: string }) => {
    const same = tabs.find((x) => x.path === f.path);
    if (same) return setActive(same.id);
    // conexão em que o script foi usado por último (se ainda existir)
    const saved = scriptConn(f.path);
    const connId = saved && conns.some((c) => c.id === saved) ? saved : selected ?? tab?.connId ?? null;
    openTab({ ...newTab(connId, f.name.replace(/\.sql$/i, ""), f.text), path: f.path });
  };
  // aba de script salvo: lembra a conexão dela (ao salvar, abrir ou trocar a conexão)
  useEffect(() => {
    for (const x of tabs) if (x.path && !x.data && !x.entity && x.connId) setScriptConn(x.path, x.connId);
  }, [tabs]);
  const globalRef = useRef<(id: string) => void>(() => {});
  globalRef.current = (id: string) => {
    if (id === "app.quickOpen") setQuick((v) => !v);
    else if (id === "app.scripts") setPicker((v) => !v);
    else if (id === "app.newScript") openTab(newTab(selected ?? tab?.connId ?? null));
    else if (id === "app.closeTab") closeTab(active);
    else if (id === "app.reopenTab") reopenTab();
    else if (id === "app.tabList") setListReq((n) => n + 1);
    else if ((id === "app.nextTab" || id === "app.prevTab") && tabs.length > 1) {
      const k = tabs.findIndex((x) => x.id === active);
      setActive(tabs[(k + (id === "app.nextTab" ? 1 : -1) + tabs.length) % tabs.length].id);
    }
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = document.activeElement as HTMLElement | null;
      // diálogo aberto (menos a própria busca rápida): atalhos gerais não valem
      const dlg = el?.closest(".overlay");
      const id = ["app.quickOpen", "app.scripts", "app.newScript", "app.closeTab", "app.reopenTab", "app.tabList", "app.nextTab", "app.prevTab"].find((x) => match(e, x));
      // F3 de novo fecha a busca de scripts; Ctrl+K a de tabelas
      const own = dlg && ((id === "app.quickOpen" && dlg.classList.contains("qo-overlay") && !dlg.classList.contains("sp-overlay"))
        || (id === "app.scripts" && dlg.classList.contains("sp-overlay")));
      if (!id || (dlg && !own)) return;
      e.preventDefault();
      e.stopPropagation();
      flashKey(id);
      globalRef.current(id);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  // Enter = ação do clique na tabela (configurações); Alt/Shift+Enter = a outra
  const openHit = (h: Hit, alt: boolean) => {
    const c = conns.find((x) => x.id === h.conn_id);
    if (!c) return;
    setQuick(false);
    // função/procedure: abre o DDL (código) da rotina
    if (h.kind === "function" || h.kind === "procedure") { void showDdl(c, h.path); return; }
    const entity = (settings().tableClick === "entity") !== alt;
    if (entity) openEntity(c, h.path); else viewData(c, h.path);
  };

  // editor de entidade: uma aba por objeto
  // (ref usado pelo Ctrl+clique do editor, registrado depois da definição)
  const openEntity = (c: ConnectionConfig, path: string[]) => {
    const same = tabs.find((x) => x.connId === c.id && x.entity?.join("\u0000") === path.join("\u0000"));
    if (same) return setActive(same.id);
    openTab({ ...newTab(c.id, `\uf0ce ${path[path.length - 1]}`), entity: path });
  };  openEntityRef.current = openEntity;


  const importDbeaver = async () => {
    try {
      const r = await api.importDbeaver();
      await reload();
      setStatus("");
      await inform(`${t.importDone}: ${r.added.length}` +
        (r.added.length ? `\n\n${r.added.join("\n")}` : "") +
        (r.skipped.length ? `\n\n${t.importSkipped}:\n${r.skipped.map(([n, why]) => `${n} (${why})`).join("\n")}` : "") +
        (r.added.length ? `\n\n${t.importNoPasswords}` : ""));
    } catch (e) { fail(e); }
  };

  // ordem de uso das abas: ao fechar a ativa, volta para a última que estava aberta
  const mru = useRef<number[]>([]);
  useEffect(() => { if (active >= 0) mru.current = [...mru.current.filter((k) => k !== active), active].slice(-50); }, [active]);
  // abas mantidas montadas (as usadas mais recentemente, até ALIVE_MAX)
  const [alive, setAlive] = useState<number[]>([]);
  useEffect(() => {
    if (active < 0) return;
    setAlive((a) => {
      if (a[a.length - 1] === active) return a;
      const n = [...a.filter((k) => k !== active), active];
      return n.length > ALIVE_MAX ? n.slice(n.length - ALIVE_MAX) : n;
    });
  }, [active]);
  // tabelas abertas em abas: indicador na árvore (chave igual à do Navigator)
  const openObjs = useMemo(() => {
    const m = new Map<string, boolean>();
    for (const x of tabs) {
      const p = x.data?.path ?? x.entity;
      if (!p || !x.connId) continue;
      const k = [x.connId, ...p].join("\u0000");
      m.set(k, m.get(k) || ((alive.includes(x.id) || x.id === active) && connected.has(x.connId)));
    }
    return m;
  }, [tabs, active, alive, connected]);
  // abas fechadas (mais recente primeiro) para reabrir
  const [closed, setClosed] = useState<ScriptTab[]>([]);
  /** fecha várias abas; a conexão que fica sem nenhuma aba e tem transação aberta pergunta antes */
  const closeTabs = async (ids: number[]): Promise<boolean> => {
    const gone = new Set(ids);
    // alterações não salvas (texto do script ou edições pendentes no grid): pergunta antes
    // edições pendentes no grid se perdem de verdade (OK em vermelho); o texto do script volta ao reabrir
    const dirty = tabs.filter((x) => gone.has(x.id) && isDirty(x));
    if (dirty.length) {
      const lost = dirty.some((x) => gridDirty.has(x.id));
      const head = dirty.length === 1
        ? t.tabCloseDirty1.replace("{0}", dirty[0].title)
        : `${t.tabCloseDirty.replace("{0}", String(dirty.length))}\n${dirty.slice(0, 5).map((x) => `• ${x.title}`).join("\n")}${dirty.length > 5 ? "\n…" : ""}`;
      if (!(await ask(head, lost))) return false;
    }
    const conIds = [...new Set(tabs.filter((x) => gone.has(x.id) && x.connId).map((x) => x.connId!))];
    for (const cid of conIds) {
      if (!connected.has(cid) || tabs.some((x) => !gone.has(x.id) && x.connId === cid)) continue;
      if (!(await settleTx(cid))) return false;
    }
    ids.forEach(dropTab);
    return true;
  };
  const closeTab = (id: number) => { void closeTabs([id]); };
  const dropTab = (id: number) => {
    dropEditorState(id);
    setTabs((ts) => {
      const gone = ts.find((x) => x.id === id);
      if (gone) setClosed((c) => [gone, ...c.filter((k) => k.id !== id)].slice(0, 30));
      const rest = ts.filter((x) => x.id !== id);
      mru.current = mru.current.filter((k) => k !== id);
      // sem abas: mostra a tela inicial com o logo
      if (id === active && rest.length) {
        const prev = [...mru.current].reverse().find((k) => rest.some((x) => x.id === k));
        setActive(prev ?? rest[rest.length - 1].id);
      }
      return rest;
    });
  };
  /** reabre uma aba fechada (a última, sem id); se o mesmo objeto/script já estiver aberto, só ativa */
  const reopenTab = (id?: number) => {
    const x = id == null ? closed[0] : closed.find((k) => k.id === id);
    if (!x) return;
    setClosed((c) => c.filter((k) => k.id !== x.id));
    const sig = (k: ScriptTab) => JSON.stringify([k.connId, k.path ?? null, k.entity ?? null, k.data?.path ?? null, k.erd ?? null]);
    const same = (x.path || x.entity || x.data || x.erd) ? tabs.find((k) => sig(k) === sig(x)) : undefined;
    if (same) return setActive(same.id);
    openTab({ ...newTab(x.connId), ...x, id: newTab(null).id, autorun: false });
  };

  const patchTab = (id: number, p: Partial<ScriptTab>) =>
    setTabs((ts) => ts.map((x) => (x.id === id ? { ...x, ...p } : x)));

  // atualização: confirma antes de reiniciar se houver trabalho aberto
  const update = useUpdate();
  // conexão caiu (tempo limite do banco, VPN): marca como desconectada; as abas
  // descarregam os dados e nada reconecta sozinho até clicar em Conectar
  useEffect(() => {
    const un = listen<string>("conn-lost", (e) => {
      const id = e.payload;
      setConnected((m) => { if (!m.has(id)) return m; const n = new Map(m); n.delete(id); return n; });
      unloadConnRef.current(id);
      const c = connsRef.current.find((x) => x.id === id);
      setStatus(`${t.connLost}: ${c?.name ?? id}`, id);
    });
    return () => { void un.then((f) => f()); };
  }, []);
  // R6: chamadas esperando a sessão da conexão (ocupada por outra consulta): aviso na barra de status
  const [connWait, setConnWait] = useState<Map<string, number>>(new Map());
  useEffect(() => {
    const un = listen<[string, number]>("conn-wait", (e) => {
      const [id, n] = e.payload;
      setConnWait((m) => { const x = new Map(m); if (n > 0) x.set(id, n); else x.delete(id); return x; });
    });
    return () => { void un.then((f) => f()); };
  }, []);
  // desconectou: as abas de tabela dessa conexão saem da memória; ao conectar de novo,
  // só a aba visível carrega, as outras quando forem abertas
  const unloadConn = (connId: string) => {
    const ids = new Set(tabs.filter((x) => x.connId === connId && (x.data || x.entity || x.erd)).map((x) => x.id));
    setAlive((a) => a.filter((k) => !ids.has(k) || k === activeRef.current));
  };
  const activeRef = useRef(active);
  activeRef.current = active;
  const unloadConnRef = useRef(unloadConn);
  unloadConnRef.current = unloadConn;
  const connsRef = useRef(conns);
  connsRef.current = conns;
  // "reiniciar e atualizar" pedido nas Configurações > Sobre
  useEffect(() => {
    const h = () => { void restartRef.current(); };
    window.addEventListener("rustql:update-restart", h);
    return () => window.removeEventListener("rustql:update-restart", h);
  }, []);
  const restartRef = useRef<() => Promise<void>>(async () => {});
  const restartToUpdate = async () => {
    const scripts = tabs.filter((x) => !x.data && !x.entity && x.text.trim()).length;
    const edits = gridPendingTotal();
    const lose = [
      connected.size && fmt(t.updLoseConns, { n: connected.size }),
      scripts && fmt(t.updLoseScripts, { n: scripts }),
      edits && fmt(t.updLoseEdits, { n: edits }),
    ].filter(Boolean);
    if (lose.length && !(await ask(`${t.updRestartQ}\n\n${lose.join("\n")}`))) return;
    void updateApi.install();
  };
  restartRef.current = restartToUpdate;

  // reiniciar para trocar a barra de título (Configurações > Aparência): avisa o que se perde
  useEffect(() => {
    const h = async () => {
      const scripts = tabs.filter((x) => !x.data && !x.entity && x.text.trim()).length;
      const edits = gridPendingTotal();
      const lose = [
        connected.size && fmt(t.updLoseConns, { n: connected.size }),
        scripts && fmt(t.updLoseScripts, { n: scripts }),
        edits && fmt(t.updLoseEdits, { n: edits }),
      ].filter(Boolean);
      if (!(await ask(lose.length ? `${t.winRestartQ}\n\n${lose.join("\n")}` : t.winRestartQ))) return;
      saveSession(tabs, active, [...connected.keys()]);
      restartApp().catch(() => void inform(t.winRestartDev));
    };
    const fn = () => void h();
    window.addEventListener("rustql:restart-app", fn);
    return () => window.removeEventListener("rustql:restart-app", fn);
  });

  // abas com algo não salvo: script alterado desde a última gravação ou grid com alterações pendentes
  const [gridDirty, setGridDirty] = useState<Set<number>>(new Set());
  useEffect(() => {
    const h = () => setGridDirty((cur) => {
      const n = pendingTabs();
      return n.size === cur.size && [...n].every((x) => cur.has(x)) ? cur : n;
    });
    h();
    window.addEventListener("rustql:pending", h);
    return () => window.removeEventListener("rustql:pending", h);
  }, []);
  const isDirty = (x: ScriptTab) => gridDirty.has(x.id) || (!x.data && !x.entity && x.text !== x.savedText);
  // F3 pelo botão do painel de scripts
  useEffect(() => {
    const h = () => setPicker(true);
    window.addEventListener("rustql:scripts-picker", h);
    return () => window.removeEventListener("rustql:scripts-picker", h);
  }, []);
  // Ctrl+K pelo botão do navegador
  useEffect(() => {
    const h = () => setQuick(true);
    window.addEventListener("rustql:quick-open", h);
    return () => window.removeEventListener("rustql:quick-open", h);
  }, []);

  const tab: ScriptTab | undefined = tabs.find((x) => x.id === active) ?? tabs[0];
  useKeymap();
  const tabConn = (tab && conns.find((c) => c.id === tab.connId)) ?? null;
  // aviso de erro de outra conexão não fica preso ao trocar para aba de outra conexão
  useEffect(() => {
    if (statusConn && tabConn && tabConn.id !== statusConn) setStatus("");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tabConn?.id]);

  // aba de tabela (dados ou definições): objeto, schema e menu do botão direito
  const tabObj = (x: ScriptTab) => {
    const path = x.data?.path ?? x.entity;
    const c = path && conns.find((k) => k.id === x.connId);
    if (!path || !c) return null;
    return { c, path, schema: splitPath(c, path).schema, name: path[path.length - 1] };
  };
  // faixa de abas: itens da lista (nome com schema, conexão na dica)
  const [listReq, setListReq] = useState(0);
  const stripItems = tabs.map((x) => {
    const o = tabObj(x);
    const c = conns.find((k) => k.id === x.connId);
    const title = x.entity ? x.title.replace(ENTITY_IC, "") : x.title;
    return { id: x.id, label: o?.schema ? `${o.schema}.${title}` : title, hint: [c?.name, x.data?.where ? `WHERE ${x.data.where}` : ""].filter(Boolean).join("\n") || undefined, dirty: isDirty(x) };
  });
  const [tabMenu, setTabMenu] = useState<{ x: number; y: number; id: number } | null>(null);
  const tabMenuItems = (id: number): MenuEntry[] => {
    const x = tabs.find((k) => k.id === id);
    if (!x) return [];
    const o = tabObj(x);
    const copy = (s: string) => writeText(s).catch(() => {});
    const others = tabs.filter((k) => k.id !== id);
    const pos = tabs.findIndex((k) => k.id === id);
    const left = tabs.slice(0, pos), right = tabs.slice(pos + 1);
    return [
      o && { label: t.copyName, icon: "\uf0c5", onClick: () => copy(o.name) },
      o && { label: t.tabCopyFull, icon: "\uf0c5", onClick: () => copy(qualifiedName(o.c.driver, o.path, o.c.properties)) },
      o && { label: t.tabCopySelect, icon: "\uf1c0", onClick: () => copy(`SELECT * FROM ${qualifiedName(o.c.driver, o.path, o.c.properties)}`) },
      o && "sep",
      o && !x.data && { label: t.viewData, icon: "\uf0ce", onClick: () => viewData(o.c, o.path) },
      o && !x.entity && { label: t.navOpen, icon: "\uf2d0", onClick: () => openEntity(o.c, o.path) },
      o && o.path[o.path.length - 2] === "tables" && { label: t.erdMenu, icon: "\uf1e0", onClick: () => window.dispatchEvent(new CustomEvent("rustql:erd", { detail: { connId: o.c.id, base: splitPath(o.c, o.path).base, focus: o.path } })) },
      o && { label: t.showDdl, icon: "\uf121", onClick: () => showDdl(o.c, o.path) },
      o && { label: t.trMenu, icon: "\uf019", onClick: () => window.dispatchEvent(new CustomEvent("rustql:export", { detail: { connId: o.c.id, path: o.path } })) },
      "sep",
      { label: t.tabClose, icon: "\uf00d", onClick: () => closeTab(id) },
      others.length > 0 && { label: t.tabCloseOthers, onClick: () => void closeTabs(others.map((k) => k.id)).then((ok) => ok && setActive(id)) },
      left.length > 0 && { label: t.tabCloseLeft, icon: "\uf100", onClick: () => void closeTabs(left.map((k) => k.id)).then((ok) => ok && left.some((k) => k.id === active) && setActive(id)) },
      right.length > 0 && { label: t.tabCloseRight, icon: "\uf101", onClick: () => void closeTabs(right.map((k) => k.id)).then((ok) => ok && right.some((k) => k.id === active) && setActive(id)) },
    ];
  };

  return (
    <div className="app" style={{ gridTemplateColumns: `${sideW}px auto 1fr` }}>
      <ResizeEdges />
      <TitleBar title={tab ? (tab.entity ? tab.title.replace(ENTITY_IC, "") : tab.title) : ""} />
      <aside className="sidebar">
        <Navigator
          conns={conns}
          drivers={drivers}
          connected={connected}
          connecting={connecting}
          selected={selected}
          openObjs={openObjs}
          busyObjs={busyObjs}
          onSelect={setSelected}
          onNew={() => setEditing("new")}
          onImport={importDbeaver}
          onEdit={setEditing}
          onRemove={remove}
          onToggleConnect={toggleConnect}
          onViewData={viewData}
          onDdl={showDdl}
          onOpenEntity={openEntity}
          onOpenScript={(c, title, sql) => openTab(newTab(c.id, title, sql))}
          onConnChanged={reload}
          onError={fail}
        />
        <ScriptsPanel
          openPaths={new Set(tabs.flatMap((x) => (x.path ? [x.path] : [])))}
          onOpen={openScriptFile}
          onNew={() => openTab(newTab(selected ?? tab?.connId ?? null))}
          onRenamed={(old, f) => { moveScriptConn(old, f.path); setTabs((ts) => ts.map((x) => (x.path === old ? { ...x, path: f.path, title: f.name.replace(/\.sql$/i, "") } : x))); }}
          onError={fail}
        />
      </aside>
      <div className="splitter" title={t.resizeHint} onMouseDown={startResize} onDoubleClick={() => saveSideW(SIDE_DEFAULT)} />
      <main className="main" ref={mainRef}>
        <TabStrip items={stripItems} active={active} onPick={setActive} onClose={closeTab} listReq={listReq}
          closed={closed.map((x) => { const c = conns.find((k) => k.id === x.connId); return { id: x.id, label: x.title, hint: c?.name, dirty: isDirty(x) }; })}
          onReopen={reopenTab} onForget={(id) => setClosed((c) => (id == null ? [] : c.filter((k) => k.id !== id)))}
          after={<><button className="icon" data-key="app.newScript" title={withKey(t.newScript, "app.newScript")} onClick={() => openTab(newTab(selected ?? tab?.connId ?? null))}>{"\uf067"}</button><WindowControls side="right" /></>}>
          {tabs.map((x) => (
            <div key={x.id} data-tid={x.id} className={"tab" + (x.id === active ? " active" : "") + (dragTab === x.id ? " dragging" : "")} onClick={() => setActive(x.id)}
              onMouseDown={(e) => startTabDrag(e, x.id)}
              onDoubleClick={() => x.connId && window.dispatchEvent(new CustomEvent("rustql:reveal", { detail: { connId: x.connId, path: x.data?.path ?? x.entity ?? x.erd?.focus ?? (x.erd?.base.length ? x.erd.base : null) } }))}
              title={x.connId ? t.tabRevealHint : undefined}
              onAuxClick={(e) => e.button === 1 && closeTab(x.id)}
              onContextMenu={(e) => { e.preventDefault(); setTabMenu({ x: e.clientX, y: e.clientY, id: x.id }); }}>
              {(() => {
                // faixa no topo com a cor do perfil da conexão da aba (Produção, Teste...)
                const col = profileOf(conns.find((c) => c.id === x.connId), profs)?.color;
                return col ? <span className="tab-bar" style={{ background: col }} data-pc={col} /> : null;
              })()}
              <span title={(() => {
                const o = tabObj(x);
                const head = o ? `${o.c.name} / ${o.schema ? o.schema + "." : ""}${o.name}` : "";
                return [head, x.data?.where ? `WHERE ${x.data.where}` : ""].filter(Boolean).join("\n") || undefined;
              })()}>
                {/* tabela: verde = carregada (montada em segundo plano), cinza = ainda não carregada */}
                {(x.data || x.entity) && (() => {
                  // carregada = montada e com a conexão aberta (desconectou: dados descarregados)
                  const on = (alive.includes(x.id) || x.id === active) && !!x.connId && connected.has(x.connId);
                  return <span className={"tab-dot" + (on ? " on" : "")} title={on ? t.tabLoaded : t.tabNotLoaded} />;
                })()}
                {/* editor de entidade: o ícone vem antes do schema (não entre schema e nome) */}
                {x.entity && <span className="tab-ic">{ENTITY_IC.trim()}</span>}
                {(() => { const o = tabObj(x); return o?.schema ? <span className="tab-schema">{o.schema}.</span> : null; })()}{x.entity ? x.title.replace(ENTITY_IC, "") : x.title}
              </span>
              {/* não salvo: bolinha no lugar do X (o X volta ao passar o mouse) */}
              <button className={"icon tab-x" + (isDirty(x) ? " dirty" : "")} title={isDirty(x) ? t.tabUnsaved : undefined}
                onClick={(e) => { e.stopPropagation(); closeTab(x.id); }}>
                <span className="tx-x">{"\uf00d"}</span><span className="tx-dot" />
              </button>
            </div>
          ))}
          {tabMenu && <CtxMenu x={tabMenu.x} y={tabMenu.y} items={tabMenuItems(tabMenu.id)} onClose={() => setTabMenu(null)} />}
        </TabStrip>
        {!tab && (

          <div className="home">
            <Logo size={96} />
            <div className="home-name">RustQL</div>
            <div className="home-keys muted">
              <button className="link" onClick={() => openTab(newTab(selected))}>{t.newScript}</button><kbd>{binding("app.newScript")}</kbd>
              <button className="link" onClick={() => setQuick(true)}>{t.homeSearch}</button><kbd>{binding("app.quickOpen")}</kbd>
              <button className="link" onClick={() => setPicker(true)}>{t.kScripts}</button><kbd>{binding("app.scripts")}</kbd>
            </div>
            <HomeRecent conns={conns} onOpen={openScriptFile} />
          </div>
        )}
        {tabs.filter((x) => alive.includes(x.id) || x.id === active).map((x) => {
          const tab = x;
          const tabConn = conns.find((c) => c.id === x.connId) ?? null;
          return (
            // abas já abertas ficam montadas (escondidas): trocar de aba não recarrega dados nem editor
            <div key={x.id} className={"tab-pane" + (x.id === active ? " on" : "")}>
            <TabIdContext.Provider value={x.id}>
            {tab.data ? tabConn && (
          <DataTab key={tab.id} conn={tabConn} path={tab.data.path} isConnected={connected.has(tabConn.id)}
            where={tab.data.where} orderBy={tab.data.orderBy}
            onFilter={(where, orderBy) => patchTab(tab.id, { data: { ...tab.data!, where, orderBy } })}
            onOpenScript={(title, text) => openTab(newTab(tab.connId, title, text))} />
        ) : tab.erd ? tabConn && (
          <ErdView key={tab.id} conn={tabConn} base={tab.erd.base} focus={tab.erd.focus} isConnected={connected.has(tabConn.id)} />
        ) : tab.entity ? tabConn && (
          <EntityEditor key={tab.id} conn={tabConn} path={tab.entity}
            isConnected={connected.has(tabConn.id)} onViewData={viewData}
            onRenamed={(p) => { patchTab(tab.id, { entity: p, title: p[p.length - 1] }); window.dispatchEvent(new CustomEvent("rustql:refresh-tree", { detail: tabConn.id })); }} />
        ) : <SqlEditor
          key={tab.id}
          text={tab.text}
          savedText={tab.path ? tab.savedText : null}
          onText={(text) => patchTab(tab.id, { text })}
          conn={tabConn}
          conns={conns}
          onConn={(connId) => patchTab(tab.id, { connId })}
          isConnected={tab.connId ? connected.has(tab.connId) : false}
          autorun={tab.autorun}
          onAutorunDone={() => patchTab(tab.id, { autorun: false })}
          tabId={tab.id}
          onTitle={(title) => patchTab(tab.id, { title })}
          onSaved={(text, path) => patchTab(tab.id, { text, savedText: text, ...(path ? { path } : {}) })}
          title={tab.title}
          path={tab.path ?? null}
          onOpenScript={(title, text) => { const nt = newTab(tab.connId, title, text); openTab(nt); return nt.id; }}
        />}
            </TabIdContext.Provider>
            </div>
          );
        })}
        <footer className="status">
          <span className="status-left">
            {tabConn && <ConnInfo c={tabConn} on={connected.has(tabConn.id)} />}
            {connWait.size > 0 && (
              <span className="connecting" title={t.connWaitHint}>
                <Spinner size={12} /> {t.connWaiting.replace("{0}", [...connWait.keys()].map((id) => conns.find((c) => c.id === id)?.name ?? id).join(", "))}
              </span>
            )}
            {ddlBusy.size > 0 && (
              <span className="connecting">
                <Spinner size={12} /> {t.ddlLoadingOf} {[...ddlBusy.values()].join(", ")}...
              </span>
            )}
            <span className={connecting.size ? "connecting" : "err"}>{status}</span>
          </span>
          <span className="status-right">
            <span className="muted">{tabConn && connected.get(tabConn.id)?.split(" on ")[0]}</span>
            <UpdatePill s={update} onRestart={restartToUpdate} bar />
            <ChangelogOnNewVersion current={update?.current} />
          </span>
        </footer>
      </main>
      {editing && (
        <ConnectionDialog
          initial={editing === "new" ? null : editing}
          drivers={drivers}
          onClose={() => setEditing(null)}
          onSave={async (cfg, password, sshPassword) => {
            try {
              const before = conns.find((x) => x.id === cfg.id);
              await api.saveConnection(cfg, password, sshPassword);
              await reload();
              setEditing(null);
              // conectada e mudou algo da sessão (somente leitura, servidor, usuário...): reconecta
              // já, senão "Somente leitura" só valeria na próxima conexão
              const key = (x: ConnectionConfig) => JSON.stringify([x.driver, x.host, x.port, x.database, x.user, x.read_only, x.ssh, x.properties]);
              if (before && connected.has(cfg.id) && key(before) !== key(cfg)) {
                try { await api.disconnect(cfg.id); } catch { /* já caiu */ }
                setConnected((m) => { const n = new Map(m); n.delete(cfg.id); return n; });
                await doConnect(cfg);
                toast(t.cdReconnected);
              }
            } catch (e) { fail(e); }
          }}
        />
      )}
      {askingSsh && (
        <SshPrompt
          conn={askingSsh.conn}
          error={askingSsh.error}
          busy={connecting.has(askingSsh.conn.id)}
          onClose={() => setAskingSsh(null)}
          onSubmit={(pw, remember) => doConnect(askingSsh.conn, askingSsh.password, remember, { password: pw })}
        />
      )}
      {picker && <ScriptPicker openPaths={new Set(tabs.flatMap((x) => (x.path ? [x.path] : [])))} onOpen={openScriptFile}
        onClose={() => setPicker(false)} onError={fail} />}
      {quick && <QuickOpen connectedCount={connected.size} conns={conns} onOpen={openHit} onClose={() => setQuick(false)} />}
      <ConfirmHost />
      {txAsk && <TxAskDialog name={txAsk.name} onDone={txAsk.resolve} />}
      {asking && (
        <PasswordPrompt
          conn={asking.conn}
          error={asking.error}
          busy={connecting.has(asking.conn.id)}
          onClose={() => { if (connecting.has(asking.conn.id)) cancelConnect(asking.conn.id); setAsking(null); }}
          onSubmit={(pw, remember) => doConnect(asking.conn, pw, remember)}
        />
      )}
    </div>
  );
}

/** prefixo do título das abas do editor de entidade */
const ENTITY_IC = "\uf0ce ";

/** Transação aberta ao fechar a última aba da conexão ou desconectar: Commit / Rollback / Cancelar.
 *  Enter = Commit, Esc = Cancelar (captura: vale com o foco em qualquer lugar). */
function TxAskDialog({ name, onDone }: { name: string; onDone(v: "commit" | "rollback" | null): void }) {
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (e.key !== "Enter" && e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      onDone(e.key === "Enter" ? "commit" : null);
    };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [onDone]);
  return (
    <div className="overlay" onMouseDown={() => onDone(null)}>
      <div className="dialog narrow" onMouseDown={(e) => e.stopPropagation()}>
        <h3 className="alert-title">{"\uf071"} {t.txOpenTitle}</h3>
        <p className="confirm-text">{t.txOpenMsg.replace("{0}", name)}</p>
        <div className="buttons">
          <button onClick={() => onDone(null)}>{t.cancel} <span className="key-hint">(Esc)</span></button>
          <button className="danger" onClick={() => onDone("rollback")}>{t.txRollback}</button>
          <button className="primary" autoFocus onClick={() => onDone("commit")}>{t.txCommit} <span className="key-hint">(Enter)</span></button>
        </div>
      </div>
    </div>
  );
}

/** Rodapé: conexão da aba ativa (perfil, nome, usuário@host:porta/banco, SSH, só leitura).
 *  Clique copia o host. */
function ConnInfo({ c, on }: { c: ConnectionConfig; on: boolean }) {
  const port = c.port ? `:${c.port}` : "";
  const where = c.driver === "sqlite" ? c.database : `${c.user ? c.user + "@" : ""}${c.host}${port}${c.database ? "/" + c.database : ""}`;
  const full = [c.name, where, c.ssh ? `SSH ${c.ssh.user}@${c.ssh.host}:${c.ssh.port}` : "", c.read_only ? t.readOnly : "", on ? t.connected : t.disconnected].filter(Boolean).join("\n");
  return (
    <span className={"st-conn" + (on ? "" : " off")} title={`${full}\n\n${t.stCopyHost}`}
      onClick={() => writeText(c.driver === "sqlite" ? c.database : c.host).catch(() => {})}>
      <ProfileDot conn={c} />
      <span className={"st-dot" + (on ? " on" : "")} />
      <b className="st-where">{where}</b>
      <span className="st-name">{c.name}</span>
      {c.ssh && <span className="st-tag" title={`SSH ${c.ssh.user}@${c.ssh.host}`}>SSH</span>}
      {c.read_only && <span className="st-tag">{"\uf023"}</span>}
    </span>
  );
}
