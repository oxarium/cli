import { serve } from '@hono/node-server';
import { Hono } from 'hono';

const app = new Hono();

// The platform's health check (oxarium.toml: health.path) asks the service itself.
app.get('/healthz', (c) => c.json({ status: 'ok' }));

// The web service's hostname serves this API under /api (oxarium.toml: mount), and the
// path arrives unchanged: every route lives under /api.
const api = new Hono();

api.get('/hello', (c) =>
  c.json({
    message: 'Hello from the Hono API',
    environment: process.env.OXARIUM_ENVIRONMENT ?? 'local',
    // Set by the platform when the environment has a database; the value is never returned.
    database: process.env.DATABASE_URL ? 'configured' : 'none',
  }),
);

app.route('/api', api);

const port = Number(process.env.PORT ?? 8080);
const server = serve({ fetch: app.fetch, port, hostname: '0.0.0.0' }, (info) => {
  console.log(`api listening on :${info.port}`);
});

// The platform sends SIGTERM and waits stop_grace_s before SIGKILL.
for (const signal of ['SIGTERM', 'SIGINT']) {
  process.on(signal, () => server.close(() => process.exit(0)));
}
