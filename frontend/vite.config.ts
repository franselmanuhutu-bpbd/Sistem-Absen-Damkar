import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import path from "node:path";

// Vite dev server (HMR) and production bundler.
// Environment variables are unified in the repository root (.env).
export default defineConfig(({ mode, command }) => {
  const rootEnvDir = path.resolve(import.meta.dirname, "..");
  const env = loadEnv(mode, rootEnvDir, "");
  const backend = env.BACKEND_URL || "http://localhost:8000";

  // Production builds target the DewaCloud Rust API unless PROD_API_BASE_URL is overridden;
  // localhost URLs from .env are ignored in production builds.
  let prodApiUrl = env.PROD_API_BASE_URL || env.API_BASE_URL || "";
  if (!prodApiUrl || prodApiUrl.includes("localhost") || prodApiUrl.includes("127.0.0.1")) {
    prodApiUrl = "https://env-bpbdmimika.user.cloudjkt02.com/api";
  }

  return {
    root: path.resolve(import.meta.dirname, "src"),
    publicDir: path.resolve(import.meta.dirname, "public"),
    envDir: rootEnvDir,
    plugins: [react(), tailwindcss()],
    define:
      command === "build"
        ? {
            "process.env.NODE_ENV": JSON.stringify("production"),
            "process.env.API_BASE_URL": JSON.stringify(prodApiUrl),
          }
        : {},
    resolve: {
      alias: { "@": path.resolve(import.meta.dirname, "src") },
    },
    // Tailwind v4 runs through its Vite plugin; ignore the legacy postcss.config.js (v3 style).
    css: { postcss: { plugins: [] } },
    server: {
      port: Number(env.PORT) || 3000, // same port Tauri's devUrl expects
      strictPort: true,
      proxy: {
        "/api": { target: backend, changeOrigin: true },
      },
    },
    build: {
      outDir: path.resolve(import.meta.dirname, "dist"),
      emptyOutDir: true,
    },
  };
});
