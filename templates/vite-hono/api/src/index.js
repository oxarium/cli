import { serve } from '@hono/node-server';
import { Hono } from 'hono';
import { cors } from 'hono/cors';

const app = new Hono();

// The front end is another origin. Set CORS_ORIGIN to its URL to allow only that one.
app.use('*', cors({ origin: process.env.CORS_ORIGIN ?? '*' }));

// The platform's health check (oxarium.toml: health.path).
app.get('/healthz', (c) => c.json({ status: 'ok' }));

app.get('/hello', (c) =>
  c.json({
    message: 'Hello from the Hono API',
    environment: process.env.OXARIUM_ENVIRONMENT ?? 'local',
    // Set by the platform when the environment has a database; the value is never returned.
    database: process.env.DATABASE_URL ? 'configured' : 'none',
  }),
);

const port = Number(process.env.PORT ?? 8080);
const server = serve({ fetch: app.fetch, port, hostname: '0.0.0.0' }, (info) => {
  console.log(`api listening on :${info.port}`);
});

// The platform sends SIGTERM and waits stop_grace_s before SIGKILL.
for (const signal of ['SIGTERM', 'SIGINT']) {
  process.on(signal, () => server.close(() => process.exit(0)));
}
