# DAMKAR Mimika — Frontend

Aplikasi frontend Sistem Informasi Absensi DAMKAR Mimika dibangun dengan **React 19**, **TypeScript**, **Tailwind CSS**, dan **shadcn/ui**, menggunakan **Vite** sebagai dev server & bundler.

## Persyaratan
- [Bun](https://bun.sh) (v1.2+) sebagai package manager, atau Node.js 20+

## Skrip yang Tersedia

Jalankan perintah berikut di dalam direktori `frontend`:

### `bun run dev`
Menjalankan server frontend di port 3000 dengan Hot Module Replacement (HMR) dan proxy otomatis untuk endpoint API (`/api/*`) ke backend FastAPI (port 8000 secara default).

Buka [http://localhost:3000](http://localhost:3000) di browser.

### `bun run build`
Melakukan bundling dan optimasi aplikasi frontend ke folder `dist` menggunakan Vite (`vite build`).

### `bun run start` (atau `bun run preview`)
Menyajikan hasil build `dist` secara lokal (`vite preview`).

### `bun run typecheck`
Menjalankan pengecekan tipe statis TypeScript (`tsc --noEmit`) tanpa menghasilkan artefak build.

## Struktur Direktori
- `vite.config.ts`: Konfigurasi Vite (dev server, HMR, proxy `/api`, build)
- `src/index.html`: Entry point HTML tunggal (SPA)
- `src/frontend.tsx`: Client-side React root mounting
- `src/App.tsx`: Definisi routing dan layout utama
- `src/components/`: Komponen antarmuka dan UI (shadcn/ui)
- `src/pages/`: Halaman-halaman aplikasi
- `tsconfig.json`: Konfigurasi TypeScript
