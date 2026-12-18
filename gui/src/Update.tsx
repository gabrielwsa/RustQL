import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { t } from "./i18n";
import { langCode } from "./settings";
import Spinner from "./components/Spinner";

// --- atualizações (gui/src-tauri/src/update.rs) ---

export type UpdateStatus = {
  state: "idle" | "checking" | "none" | "available" | "downloading" | "ready" | "installing" | "error";
  current: string;
  version: string | null;
  url: string;
  mode: "auto" | "manual";
  install: "appimage" | "pacman" | "apt" | "dnf" | "zypper" | "rpm" | "manual";
  needsPassword: boolean;
  percent: number;
  error: string | null;
};

export const updateApi = {
  status: () => invoke<UpdateStatus>("update_status"),
  check: () => invoke<UpdateStatus>("update_check"),
  download: () => invoke<void>("update_download"),
  install: () => invoke<void>("update_install"),
  openPage: () => invoke<void>("update_open_page"),
  openRepo: () => invoke<void>("update_open_repo"),
  changelog: () => invoke<ChangelogEntry[]>("update_changelog"),
};

export type ChangelogEntry = { version: string; date: string; pt: string; es: string; en: string };

/** compara versões x.y.z (pré-lançamento ignorado) */
const newer = (a: string, b: string) => {
  const p = (v: string) => v.split("-")[0].split(".").map(Number);
  const x = p(a), y = p(b);
  for (let i = 0; i < 3; i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  return false;
};

/** "### título" e "- item" das notas do release */
function Notes({ text }: { text: string }) {
  const out: React.ReactNode[] = [];
  let items: string[] = [];
  const flush = () => { if (items.length) out.push(<ul key={out.length}>{items.map((x, i) => <li key={i}>{x}</li>)}</ul>); items = []; };
  for (const raw of text.split("\n")) {
    const l = raw.trim();
    if (!l) continue;
    if (l.startsWith("- ")) { items.push(l.slice(2)); continue; }
    if (/^\s/.test(raw) && items.length) { items[items.length - 1] += " " + l; continue; }
    flush();
    out.push(l.startsWith("#") ? <div key={out.length} className="cl-title">{l.replace(/^#+\s*/, "")}</div> : <p key={out.length}>{l}</p>);
  }
  flush();
  return <>{out}</>;
}

/** Janela das Novidades (por cima de tudo; Esc, Fechar ou clique fora fecham). */
export function ChangelogDialog({ current, onClose }: { current: string; onClose(): void }) {
  useEffect(() => {
    // Esc fecha só esta janela (não o diálogo de Configurações de baixo)
    const k = (e: KeyboardEvent) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); onClose(); } };
    window.addEventListener("keydown", k, true);
    return () => window.removeEventListener("keydown", k, true);
  }, [onClose]);
  return createPortal(
    <div className="overlay" onMouseDown={(e) => { e.stopPropagation(); onClose(); }}>
      <div className="dialog changelog-dlg" onMouseDown={(e) => e.stopPropagation()}>
        <h3>{t.aboutChangelog}</h3>
        <Changelog current={current} />
        <div className="buttons">
          <button className="primary" autoFocus onClick={onClose}>{t.close} <span className="key-hint">(Esc)</span></button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

/** Botão que abre a janela das Novidades. */
export function ChangelogButton({ className, title, current, label }: { className?: string; title?: string; current: string; label?: React.ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" className={className} title={title} onClick={() => setOpen(true)}>{label ?? t.aboutChangelog}</button>
      {open && <ChangelogDialog current={current} onClose={() => setOpen(false)} />}
    </>
  );
}

/** Abre as Novidades sozinho na primeira vez que uma versão é aberta. */
export function ChangelogOnNewVersion({ current }: { current: string | undefined }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (!current) return;
    const seen = localStorage.getItem("changelogSeen");
    localStorage.setItem("changelogSeen", current);
    if (seen !== current) setOpen(true);
  }, [current]);
  return open && current ? <ChangelogDialog current={current} onClose={() => setOpen(false)} /> : null;
}

/** Novidades de cada versão (notas dos releases no GitHub); as mais novas que a instalada em destaque. */
export function Changelog({ current }: { current: string }) {
  const [list, setList] = useState<ChangelogEntry[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [open, setOpen] = useState<Set<string>>(new Set());
  useEffect(() => {
    updateApi.changelog().then((all) => {
      // só as 5 versões mais recentes
      const l = all.slice(0, 5);
      setList(l);
      // as 3 mais novas abertas; o resto recolhido
      setOpen(new Set(l.slice(0, 3).map((e) => e.version)));
    }, (e) => setErr(updError(String(e))));
  }, [current]);
  if (err) return <div className="muted small">{fmt(t.updError, { e: err })}</div>;
  if (!list) return <div className="muted small"><Spinner size={12} /> {t.clLoading}</div>;
  return (
    <div className="changelog">
      {list.map((e) => {
        const isNew = !!current && newer(e.version, current);
        const on = open.has(e.version);
        return (
          <div key={e.version} className={"cl-ver" + (isNew ? " new" : "")}>
            <button type="button" className="cl-head" onClick={() => setOpen((s) => { const n = new Set(s); if (on) n.delete(e.version); else n.add(e.version); return n; })}>
              <span className="cl-chev">{on ? "\uf078" : "\uf054"}</span>
              <b>{e.version}</b>
              {e.version === current && <span className="cl-tag">{t.clInstalled}</span>}
              {isNew && <span className="cl-tag new">{t.clNew}</span>}
              <span className="cl-date">{e.date.split("-").reverse().join("/")}</span>
            </button>
            {on && (() => {
              const lc = langCode();
              const notes = (lc === "es" ? e.es : lc === "en" ? e.en : e.pt) || (lc === "en" ? e.es : "") || e.pt || e.es;
              return <div className="cl-body">{notes ? <Notes text={notes} /> : <span className="muted">{t.clEmpty}</span>}</div>;
            })()}
          </div>
        );
      })}
    </div>
  );
}

/** troca {chave} pelo valor */
export const fmt = (s: string, v: Record<string, string | number>) =>
  s.replace(/\{(\w+)\}/g, (m, k) => (k in v ? String(v[k]) : m));

/** Erro do backend: `upd:<código>[|detalhe]` vira texto traduzido; o resto passa como veio. */
export function updError(e: string | null | undefined): string {
  if (!e) return "";
  if (!e.startsWith("upd:")) return e;
  const [c, detail = ""] = e.slice(4).split(/\|(.*)/s);
  const map: Record<string, string> = {
    rate_limited: t.updErrRateLimited,
    no_build: t.updErrNoBuild,
    no_sums: t.updErrNoSums,
    sha_mismatch: t.updErrSha,
    download_failed: t.updErrDownload,
    not_writable: t.updErrNotWritable,
    cancelled: t.updErrCancelled,
    denied: t.updErrDenied,
    no_pkexec: t.updErrNoPkexec,
  };
  return map[c] ? fmt(map[c], { e: detail }) : e;
}

export const installLabel = (i: UpdateStatus["install"]) =>
  ({ appimage: t.instAppImage, pacman: t.instPacman, apt: t.instApt, dnf: t.instDnf, zypper: t.instZypper, rpm: t.instRpm, manual: t.instManual })[i];

/** Estado do atualizador, sincronizado com o Rust (evento "update-status"). */
export function useUpdate(): UpdateStatus | null {
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  useEffect(() => {
    updateApi.status().then(setStatus, () => {});
    const off = listen<UpdateStatus>("update-status", (e) => setStatus(e.payload));
    return () => void off.then((f) => f());
  }, []);
  return status;
}

// alterações do grid ainda não gravadas, por grid montado (para avisar antes de reiniciar)
// guardado na window: sobrevive a hot-reload do módulo (senão a marca * da aba se perde)
const gw = window as unknown as { __rqPending?: Map<symbol, { n: number; tab: number | null }> };
const gridPending = (gw.__rqPending ??= new Map());
export function setGridPending(key: symbol, n: number, tab: number | null = null) {
  const old = gridPending.get(key);
  if (n > 0 ? old?.n === n && old.tab === tab : !old) return; // nada mudou
  if (n > 0) gridPending.set(key, { n, tab }); else gridPending.delete(key);
  window.dispatchEvent(new Event("rustql:pending"));
}
export const gridPendingTotal = () => [...gridPending.values()].reduce((a, b) => a + b.n, 0);
/** abas com alterações do grid não gravadas */
export const pendingTabs = () => new Set([...gridPending.values()].flatMap((x) => (x.tab == null ? [] : [x.tab])));

const DOWN = "\uf019", RESTART = "\uf021";

/** Aviso de atualização: nova versão -> baixando -> reiniciar e atualizar.
 *  `bar`: bloco no canto da barra de status (versão + ação em cinza); senão, pílula (Sobre). */
export function UpdatePill({ s, onRestart, bar }: { s: UpdateStatus | null; onRestart: () => void; bar?: boolean }) {
  if (!s || !["available", "downloading", "ready", "installing"].includes(s.state)) return null;
  const v = s.version ?? "";
  if (bar) {
    const mark = (cls: string, ico: React.ReactNode, act: string, title?: string, onClick?: () => void) =>
      onClick
        ? <button className={"upd-mark " + cls} title={title} onClick={onClick}><span className="upd-ico">{ico}</span>{v}<span className="upd-act">{act}</span></button>
        : <span className={"upd-mark " + cls} title={title}><span className="upd-ico">{ico}</span>{v}<span className="upd-act">{act}</span></span>;
    if (s.state === "downloading") return mark("busy", <Spinner size={14} />, `${s.percent ?? 0}%`, fmt(t.updDownloading, { p: s.percent }));
    if (s.state === "installing") return mark("busy", <Spinner size={14} />, t.updBarInstalling, s.needsPassword ? t.updInstallingPw : t.updInstalling);
    if (s.state === "ready") {
      const hint = s.needsPassword ? t.updHintReadyPw : t.updHintReady;
      return mark(s.error ? "bad" : "ready", RESTART, t.updBarRestart, s.error ? `${updError(s.error)} - ${hint}` : `${fmt(t.updReady, { v })} - ${hint}`, onRestart);
    }
    if (s.error) return mark("bad", DOWN, t.updBarRetry, fmt(t.updFailed, { e: updError(s.error) }), () => void updateApi.download());
    return mark("", DOWN, t.updBarGet, `${fmt(s.mode === "auto" ? t.updAvailable : t.updManual, { v })} - ${s.mode === "auto" ? t.updHintAuto : t.updHintManual}`, () => void updateApi.download());
  }
  if (s.state === "downloading")
    return <span className="upd-pill busy"><span className="upd-ico"><Spinner size={14} /></span>{fmt(t.updDownloading, { p: s.percent })}</span>;
  if (s.state === "installing")
    return <span className="upd-pill busy"><span className="upd-ico"><Spinner size={14} /></span>{s.needsPassword ? t.updInstallingPw : t.updInstalling}</span>;
  if (s.state === "ready") {
    // instalação cancelada ou que falhou fica aqui, com o motivo na dica
    const hint = s.needsPassword ? t.updHintReadyPw : t.updHintReady;
    return (
      <button className={"upd-pill " + (s.error ? "bad" : "ready")} title={s.error ? `${updError(s.error)} - ${hint}` : hint} onClick={onRestart}>
        <span className="upd-ico">{RESTART}</span>{fmt(t.updReady, { v })}
      </button>
    );
  }
  // download que falhou: o motivo na dica, o clique tenta de novo
  if (s.error)
    return (
      <button className="upd-pill bad" title={fmt(t.updFailed, { e: updError(s.error) })} onClick={() => void updateApi.download()}>
        <span className="upd-ico">{DOWN}</span>{fmt(t.updRetry, { v })}
      </button>
    );
  return (
    <button className="upd-pill" title={s.mode === "auto" ? t.updHintAuto : t.updHintManual} onClick={() => void updateApi.download()}>
      <span className="upd-ico">{DOWN}</span>{fmt(s.mode === "auto" ? t.updAvailable : t.updManual, { v })}
    </button>
  );
}

/** Sobre: linhas (versão, instalação, novidades, código-fonte) com a ação de cada uma à direita. */
export function AboutPane() {
  const s = useUpdate();
  const [checking, setChecking] = useState(false);
  // erro da verificação manual (o resto vem do estado do atualizador)
  const [checkErr, setCheckErr] = useState<string | null>(null);
  const check = () => {
    setChecking(true);
    setCheckErr(null);
    updateApi.check()
      .then((r) => { if (r.state === "error") setCheckErr(updError(r.error)); }, (e) => setCheckErr(String(e)))
      .finally(() => setChecking(false));
  };
  const restart = () => window.dispatchEvent(new Event("rustql:update-restart"));
  const v = s?.version ?? "";
  const st = s?.state ?? "idle";
  // etiqueta ao lado da versão atual: situação da atualização (detalhe na dica)
  let tag: { cls: string; text: React.ReactNode; title?: string } | null = null;
  if (checking) tag = { cls: "", text: <><Spinner size={12} />{t.updChecking}</> };
  else if (checkErr || st === "error") tag = { cls: "bad", text: t.aboutTagErr, title: fmt(t.updError, { e: checkErr ?? updError(s?.error) }) };
  else if (st === "available") tag = s?.error
    ? { cls: "bad", text: fmt(t.aboutTagNew, { v }), title: fmt(t.updFailed, { e: updError(s.error) }) }
    : { cls: "new", text: fmt(t.aboutTagNew, { v }) };
  else if (st === "downloading") tag = { cls: "new", text: <><Spinner size={12} />{fmt(t.updDownloading, { p: s?.percent ?? 0 })}</> };
  else if (st === "ready") tag = { cls: s?.error ? "bad" : "ok", text: fmt(t.aboutTagReady, { v }), title: s?.error ? updError(s.error) : fmt(t.aboutReadyMsg, { v }) };
  else if (st === "installing") tag = { cls: "new", text: <><Spinner size={12} />{t.updInstalling}</>, title: s?.needsPassword ? t.updInstallingPw : undefined };
  else if (st === "none") tag = { cls: "ok", text: t.aboutTagLatest };
  const busy = checking || st === "downloading" || st === "installing";
  return (
    <div className="about-rows">
      <div className="about-row">
        <span className="k">{t.aboutVersion}</span>
        <span className="v">
          <span>RustQL {s?.current ?? ""}</span>
          {tag && <span className={"about-tag " + tag.cls} title={tag.title}>{tag.text}</span>}
        </span>
        <span className="a">
          {st === "available" && (
            <button type="button" className="primary" title={s?.mode === "manual" ? t.updHintManual : t.updHintAuto} onClick={() => void updateApi.download()}>
              <span className="upd-ico">{DOWN}</span>{s?.error ? t.updBarRetry : t.aboutDownloadBtn}
            </button>
          )}
          {st === "ready" && (
            <button type="button" className="primary go" title={s?.needsPassword ? t.updHintReadyPw : t.updHintReady} onClick={restart}>
              <span className="upd-ico">{RESTART}</span>{t.aboutRestart}
            </button>
          )}
        </span>
      </div>

      <div className="about-row">
        <span className="k">{t.aboutInstall}</span>
        <span className="v" title={s?.mode === "manual" ? t.aboutManualNote : t.aboutAutoNote}><span className="ell">{s ? installLabel(s.install) : ""}</span></span>
        <span className="a">
          <button type="button" disabled={busy} onClick={check}><span className="upd-ico">{RESTART}</span>{t.aboutCheck}</button>
        </span>
      </div>

      <div className="about-row">
        <span className="k">{t.aboutChangelog}</span>
        <span className="v muted"><span className="ell">{t.aboutClDesc}</span></span>
        <span className="a">
          <ChangelogButton current={s?.current ?? ""} label={<><span className="upd-ico">{"\uf15c"}</span>{t.aboutView}</>} />
        </span>
      </div>

      <div className="about-row">
        <span className="k">{t.aboutRepo}</span>
        <span className="v">
          <button type="button" className="link about-link" onClick={() => void updateApi.openRepo()}>
            <span className="upd-ico">{"\uf09b"}</span>github.com/gabrielwsa/RustQL
          </button>
        </span>
        <span className="a" />
      </div>
    </div>
  );
}
