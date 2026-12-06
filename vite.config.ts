import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { resolve } from "path";

const host = process.env.TAURI_DEV_HOST;

// https://vitejs.dev/config/
export default defineConfig(async () => ({
  plugins: [react(), tailwindcss()],

  // Alias de chemins
  resolve: {
    alias: {
      "@": resolve(__dirname, "./src"),
      "@/bindings": resolve(__dirname, "./src/bindings.ts"),
    },
  },

  // Plusieurs points d'entrée : l'app principale et la barre flottante
  build: {
    rollupOptions: {
      input: {
        main: resolve(__dirname, "index.html"),
        overlay: resolve(__dirname, "src/overlay/index.html"),
      },
    },
  },

  // Options de Vite adaptées au développement Tauri, appliquées seulement par `tauri dev` ou `tauri build`
  //
  // 1. empêche Vite de masquer les erreurs Rust
  clearScreen: false,
  // 2. Tauri attend un port fixe : échec si ce port n'est pas libre
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. demande à Vite de ne pas surveiller `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
