import { useEffect, useRef } from "react";

/** Anel de carregamento: arco na cor de destaque que gira e "respira" (cresce e encolhe).
 *  Animado por JS: o WebKitGTK desliga animações CSS quando o desktop está com animações desativadas. */
export default function Spinner({ size = 10 }: { size?: number }) {
  const el = useRef<SVGSVGElement>(null);
  const arc = useRef<SVGCircleElement>(null);
  useEffect(() => {
    let raf = 0;
    const t0 = performance.now();
    const C = 2 * Math.PI * 9; // circunferência (r = 9 no viewBox 24)
    const tick = (now: number) => {
      const ms = now - t0;
      if (el.current) el.current.style.transform = `rotate(${(ms * 0.36) % 360}deg)`;
      if (arc.current) {
        // arco entre 15% e 70% da volta, ciclo de 1,4 s
        const k = 0.425 + 0.275 * Math.sin((ms / 1400) * 2 * Math.PI);
        arc.current.style.strokeDasharray = `${C * k} ${C}`;
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, []);
  const w = size < 14 ? 3 : 2.6;
  return (
    <svg ref={el} className="spinner" width={size} height={size} viewBox="0 0 24 24" aria-hidden>
      <circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" strokeOpacity="0.16" strokeWidth={w} />
      <circle ref={arc} cx="12" cy="12" r="9" fill="none" stroke="var(--accent)" strokeWidth={w} strokeLinecap="round" />
    </svg>
  );
}
