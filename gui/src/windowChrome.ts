// Estado da janela sem decoração (sem i18n/React: settings.ts importa daqui).
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

export const inTauri = () => "__TAURI_INTERNALS__" in window;
export const win = () => getCurrentWindow();
/** barra própria ativa */
export const ownTitlebar = () => document.documentElement.classList.contains("own-titlebar");

// maximizada: sem bordas de redimensionar nem moldura; o botão vira "restaurar"
export const maxListeners = new Set<(m: boolean) => void>();
export let maxState = false;
let maxWatch = false;
export function watchMax() {
  if (maxWatch || !inTauri()) return;
  maxWatch = true;
  const upd = () => void win().isMaximized().then((m) => {
    maxState = m;
    document.documentElement.classList.toggle("win-max", m);
    maxListeners.forEach((f) => f(m));
  });
  upd();
  void win().onResized(upd);
}

/** a barra que está valendo agora (decidida no Rust ao criar a janela, a partir de window.json) */
export let systemTitlebarActive = true;
if (inTauri()) {
  void win().isDecorated().then((d) => {
    systemTitlebarActive = d;
    document.documentElement.classList.toggle("own-titlebar", !d);
    if (!d) watchMax();
  });
}

/** chamado por settings.apply: grava a escolha para o próximo início (trocar exige reiniciar) */
let lastSaved: boolean | null = null;
export function setSystemTitlebar(system: boolean) {
  if (!inTauri() || lastSaved === system) return;
  lastSaved = system;
  void invoke("set_system_titlebar", { on: system }).catch(() => {});
}

/** reinicia o app (App.tsx pergunta antes o que vai se perder) */
export const restartApp = () => invoke("restart_app");
