import { useEffect, useRef, useState } from "react";
import Spinner from "./Spinner";
import { t } from "../i18n";
import { busyBefore, onInflight } from "../api";

// Animação de "consulta executando". Tudo por requestAnimationFrame: o WebKitGTK
// desliga animações CSS quando o desktop está com animações desativadas.

/** Barra fina indeterminada: um trecho claro correndo da esquerda para a direita. */
export function RunBar() {
  const el = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let raf = 0;
    const t0 = performance.now();
    const tick = (now: number) => {
      // 1,4 s por passada; o trecho entra pela esquerda e sai pela direita
      const p = ((now - t0) % 1400) / 1400;
      if (el.current) el.current.style.transform = `translateX(${-40 + p * 140}%)`;
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, []);
  return <div className="run-bar"><div ref={el} className="run-bar-fill" /></div>;
}

/** Tempo desde que a execução começou (atualiza 10x por segundo). */
export function useElapsed(): string {
  const [ms, setMs] = useState(0);
  useEffect(() => {
    const t0 = performance.now();
    const id = window.setInterval(() => setMs(performance.now() - t0), 100);
    return () => window.clearInterval(id);
  }, []);
  return ms < 60000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60000)} min ${Math.floor((ms % 60000) / 1000)} s`;
}

function Elapsed() {
  return <span className="run-time">{useElapsed()}</span>;
}

/** Outra consulta desta conexão foi pedida antes desta (`mark`, de inflightMark) e ainda
 *  não acabou: a sessão é uma só, então esta espera (P9). */
function useWaiting(connId?: string, mark?: number): boolean {
  const still = () => !!connId && mark != null && busyBefore(connId, mark);
  const [waiting, setWaiting] = useState(still);
  useEffect(() => { setWaiting(still()); return onInflight(() => setWaiting(still())); }, [connId, mark]); // eslint-disable-line react-hooks/exhaustive-deps
  return waiting;
}

/** Cobre a área do resultado: barra correndo, anel, tempo e botão de cancelar. */
export function RunOverlay({ onCancel, solid, connId, mark }: { onCancel?: () => void; solid?: boolean; connId?: string; mark?: number }) {
  const waiting = useWaiting(connId, mark);
  return (
    <div className={"run-overlay" + (solid ? " solid" : "")}>
      <div className="run-card">
        <Spinner size={22} />
        <span className="run-label">{waiting ? t.runWaiting : t.running}</span>
        <Elapsed />
        {onCancel && <button className="danger" onClick={onCancel}>{"\uf04d"} {t.stop}</button>}
      </div>
    </div>
  );
}

/** Versão em linha (barra do editor e painel recolhido). */
export function RunInline({ onCancel }: { onCancel?: () => void }) {
  return (
    <span className="run-inline">
      <Spinner size={14} /> {t.running} <Elapsed />
      {onCancel && <button className="danger" onClick={onCancel}>{"\uf04d"} {t.stop}</button>}
    </span>
  );
}
