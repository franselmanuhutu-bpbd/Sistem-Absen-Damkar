import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import path from "node:path";

// Vite dev server (HMR) and production bundler. index.html lives in src/, so that is the root.
export default defineConfig(({ mode, command }) => {
  const env = loadEnv(mode, import.meta.dirname, "");
  const backend = env.BACKEND_URL || "http://localhost:8000";

  // Production builds always target the production API unless PROD_API_BASE_URL is given;
  // localhost URLs from .env are ignored (same behaviour as the former Bun build script).
  let prodApiUrl = env.PROD_API_BASE_URL || env.API_BASE_URL || "";
  if (!prodApiUrl || prodApiUrl.includes("localhost") || prodApiUrl.includes("127.0.0.1")) {
    prodApiUrl = "https://sistem-absen-damkar.vercel.app/api";
  }

  return {
    root: path.resolve(import.meta.dirname, "src"),
    publicDir: path.resolve(import.meta.dirname, "public"),
    envDir: import.meta.dirname,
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
