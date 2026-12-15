import { Component, StrictMode, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles.css";
import { apply } from "./settings";
import { installUi } from "./ui";

apply();
installUi();

// erro de JS nunca deixa a janela em branco: mostra a mensagem
function showFatal(msg: string) {
  const el = document.getElementById("fatal") ?? document.body.appendChild(Object.assign(document.createElement("pre"), { id: "fatal" }));
  el.textContent = `Erro interno:\n${msg}`;
  el.setAttribute("style", "position:fixed;inset:auto 0 0 0;max-height:40%;overflow:auto;margin:0;padding:10px;background:#2a1215;color:#e06c75;font:12px monospace;z-index:9999;white-space:pre-wrap");
}
window.addEventListener("error", (e) => showFatal(String(e.error?.stack ?? e.message)));
window.addEventListener("unhandledrejection", (e) => console.error(e.reason));

class Boundary extends Component<{ children: ReactNode }, { err: string | null }> {
  state = { err: null as string | null };
  static getDerivedStateFromError(e: unknown) { return { err: String((e as Error)?.stack ?? e) }; }
  render() {
    if (this.state.err) {
      return <pre style={{ padding: 16, color: "#e06c75", whiteSpace: "pre-wrap", font: "12px monospace" }}>{`Erro interno:\n${this.state.err}`}</pre>;
    }
    return this.props.children;
  }
}

// espera a fonte embutida para medir texto (grid, editor) com as métricas certas
const fonts = Promise.all([
  document.fonts.load('14px "rustql mono"'),
  document.fonts.load('bold 14px "rustql mono"'),
  document.fonts.load('14px "rustql icons"', "\uf00d"),
]);
Promise.allSettled([fonts]).finally(() => {
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <Boundary><App /></Boundary>
    </StrictMode>,
  );
});

// sem o menu nativo do WebKit (Voltar/Recarregar/Inspecionar) fora de campos de texto
document.addEventListener("contextmenu", (e) => {
  const el = e.target as HTMLElement | null;
  if (el?.closest("input, textarea, .cm-editor")) return;
  e.preventDefault();
});

// Ctrl segurado: células de chave estrangeira viram "link" (Ctrl+clique abre a tabela)
const ctrlHeld = (e: KeyboardEvent) => document.body.classList.toggle("ctrl-held", e.ctrlKey || e.metaKey);
window.addEventListener("keydown", ctrlHeld);
window.addEventListener("keyup", ctrlHeld);
window.addEventListener("blur", () => document.body.classList.remove("ctrl-held"));
