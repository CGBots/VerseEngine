// Compilation de production de la page de test (`app-harness.html`), pour mesurer les
// performances sans le mode développement de React : voir `e2e/map-perf.cjs`.
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  build: { target: 'es2022', outDir: process.env.OUT, emptyOutDir: true, rollupOptions: { input: 'app-harness.html' } },
});
