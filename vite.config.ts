import tailwindcss from '@tailwindcss/vite';
import { tanstackRouter } from '@tanstack/router-plugin/vite';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

// Tauri expects a fixed port and needs to know when the dev server is ready.
export default defineConfig({
  plugins: [tanstackRouter({ target: 'react', autoCodeSplitting: false }), react(), tailwindcss()],
  clearScreen: false,
  // BETTER_AUTH_URL, from .env or the environment, becomes the default server URL.
  envDir: process.env.OVERLOOK_ENV_DIR,
  envPrefix: ['VITE_', 'BETTER_AUTH_URL'],
  server: {
    port: 1420,
    strictPort: true,
    fs: {
      // Replaces Vite's default list, so its four entries are repeated first.
      deny: [
        '.env',
        '.env.*',
        '*.{crt,pem}',
        '**/.git/**',
        '**/fixtures/**',
        '**/*.db',
        '**/*.db-wal',
        '**/*.db-shm',
      ],
    },
    watch: {
      // src-tauri changes are handled by the Rust toolchain, not Vite.
      ignored: ['**/src-tauri/**', '**/fixtures/**'],
    },
  },
});
