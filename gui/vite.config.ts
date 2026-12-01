import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// porta fixa: o tauri.conf.json aponta o devUrl para ela (1420 é do sshdeck)
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1421, strictPort: true },
  build: { chunkSizeWarningLimit: 2000 },
});
