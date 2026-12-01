import { useEffect, useRef } from "react";

/** Anel de carregamento. Gira por JS: o WebKitGTK desliga animações CSS
 *  quando o desktop está com animações desativadas. */
export default function Spinner({ size = 10 }: { size?: number }) {
  const el = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    let raf = 0;
    const t0 = performance.now();
    const tick = (now: number) => {
      if (el.current) el.current.style.transform = `rotate(${((now - t0) * 0.4) % 360}deg)`;
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, []);
  return <span ref={el} className="spinner" style={{ width: size, height: size }} />;
}
