import { spawn } from "node:child_process";
import path from "node:path";
import fs from "node:fs";

const rootDir = path.resolve(import.meta.dir, "..");
const repoRootDir = path.resolve(rootDir, "..");
const repoEnvPath = path.join(repoRootDir, ".env");
const keyPath = path.join(rootDir, "src-tauri", "damkar.key");

function readKeyFromRootEnv(envPath: string, keyName: string): string | undefined {
  if (!fs.existsSync(envPath)) return undefined;
  const content = fs.readFileSync(envPath, "utf-8");
  for (const line of content.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const eqIdx = trimmed.indexOf("=");
    if (eqIdx === -1) continue;
    const k = trimmed.slice(0, eqIdx).trim();
    if (k === keyName) {
      return trimmed.slice(eqIdx + 1).trim().replace(/^["']|["']$/g, "");
    }
  }
  return undefined;
}

let privateKey =
  process.env.TAURI_SIGNING_PRIVATE_KEY?.trim() ||
  readKeyFromRootEnv(repoEnvPath, "TAURI_SIGNING_PRIVATE_KEY")?.trim();

if (!privateKey) {
  if (fs.existsSync(keyPath)) {
    privateKey = fs.readFileSync(keyPath, "utf-8").trim();
  } else {
    console.error("Error: Private key not found in env (TAURI_SIGNING_PRIVATE_KEY) or file at", keyPath);
    process.exit(1);
  }
}

const env = {
  ...process.env,
  NODE_ENV: "production",
  API_BASE_URL: "https://env-bpbdmimika.user.cloudjkt02.com/api",
  BACKEND_URL: "https://env-bpbdmimika.user.cloudjkt02.com",
  PROD_API_BASE_URL: "https://env-bpbdmimika.user.cloudjkt02.com/api",
  TAURI_SIGNING_PRIVATE_KEY: privateKey,
};

console.log("\n=======================================================");
console.log("  Building Signed Tauri Desktop App with Auto-Updater  ");
console.log("=======================================================\n");

const child = spawn("bunx", ["tauri", "build"], {
  cwd: rootDir,
  env,
  stdio: "inherit",
  shell: true,
});

child.on("exit", (code) => {
  if (code === 0) {
    console.log("\nBuild & signing completed successfully!");
    try {
      import("./generate-manifest.ts");
    } catch (e) {
      console.error("Notice: Could not auto-generate latest.json:", e);
    }
  } else {
    process.exit(code ?? 0);
  }
});
