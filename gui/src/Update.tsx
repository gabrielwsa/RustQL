import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { t } from "./i18n";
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
};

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

/** Aviso na barra de status: nova versão -> baixando -> reiniciar e atualizar. */
export function UpdatePill({ s, onRestart }: { s: UpdateStatus | null; onRestart: () => void }) {
  if (!s || !["available", "downloading", "ready", "installing"].includes(s.state)) return null;
  const v = s.version ?? "";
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

/** Sobre: versão, tipo de instalação, verificar atualizações e o repositório. */
export function AboutPane() {
  const s = useUpdate();
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<{ text: string; err?: boolean } | null>(null);
  const check = () => {
    setChecking(true);
    setResult(null);
    updateApi.check()
      .then((r) => {
        if (r.state === "available") setResult({ text: fmt(t.updFound, { v: r.version ?? "" }) });
        else if (r.state === "none") setResult({ text: fmt(t.updNone, { v: r.current }) });
        else if (r.state === "ready") setResult({ text: fmt(t.updReady, { v: r.version ?? "" }) });
        else if (r.state === "error") setResult({ text: fmt(t.updError, { e: updError(r.error) }), err: true });
        else if (r.state === "downloading") setResult({ text: fmt(t.updDownloading, { p: r.percent }) });
      }, (e) => setResult({ text: fmt(t.updError, { e: String(e) }), err: true }))
      .finally(() => setChecking(false));
  };
  return (
    <>
      <span className="f-label">{t.aboutVersion}</span>
      <div className="f-field">RustQL {s?.current ?? ""}</div>
      <span className="f-label">{t.aboutInstall}</span>
      <div className="f-field">{s ? installLabel(s.install) : ""}</div>
      <span className="f-label">{t.aboutUpdates}</span>
      <div className="f-field about-check">
        <button type="button" disabled={checking} onClick={check}>
          <span className="upd-ico">{checking ? <Spinner size={14} /> : RESTART}</span>
          {checking ? t.updChecking : t.updCheck}
        </button>
        {/* nova versão: o mesmo botão da barra de status (baixar / reiniciar) */}
        <UpdatePill s={s} onRestart={() => window.dispatchEvent(new Event("rustql:update-restart"))} />
      </div>
      {result && <><span className="f-label" /><div className={"f-field about-result " + (result.err ? "err" : "")}>{result.text}</div></>}
      <span className="f-label" />
      <div className="f-field muted small set-note">{s?.mode === "manual" ? t.aboutManualNote : t.aboutAutoNote}</div>
      <span className="f-label">{t.aboutRepo}</span>
      <div className="f-field">
        <button type="button" className="link about-link" onClick={() => void updateApi.openRepo()}>
          <span className="upd-ico">{"\uf09b"}</span>github.com/gabrielwsa/RustQL
        </button>
      </div>
    </>
  );
}
