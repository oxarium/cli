import { defineConfig } from 'vite';

// In development the API runs beside the front end (cd api && npm run dev). Forwarding /api
// keeps the browser on one origin, as the deployed app is.
export default defineConfig({
  server: { proxy: { '/api': 'http://localhost:8080' } },
});
