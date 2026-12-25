import { Hono } from 'hono';
// @oxarium/sdk, bundled into the template until it is on npm (then: import from '@oxarium/sdk').
import { isOxariumError, oxarium } from '../vendor/oxarium-sdk.js';

// What the Upgrade button sells and what it grants: create a product with this code that grants
// this entitlement (dashboard: the project's Billing).
export const PRODUCT = 'pro_monthly';
const ENTITLEMENT = 'pro';

// The web service's hostname serves this API under /api (oxarium.toml: mount), and the path
// arrives unchanged: every route lives under /api, so the browser sees one origin.
const base = '/api';
let client;

/**
 * The SDK, or null while sign-in is off for the project: the platform sets OXARIUM_CLIENT_ID once it
 * is on, with OXARIUM_API_URL, OXARIUM_SIGN_IN_URL and OXARIUM_SECRET_KEY (a server of 0.1.0-rc.4 or
 * newer).
 */
function ox() {
  client ??= process.env.OXARIUM_CLIENT_ID
    ? oxarium({
        routes: {
          login: `${base}/auth/login`,
          callback: `${base}/auth/callback`,
          logout: `${base}/auth/logout`,
          checkout: `${base}/billing/checkout`,
        },
      })
    : null;
  return client;
}

export const app = new Hono();

// The platform's health check (oxarium.toml: health.path) asks the service itself.
app.get('/healthz', (c) => c.json({ status: 'ok' }));

const api = app.basePath(base);
const off = (c) => c.json({ code: 'sign_in_off' }, 503);
/** One of the SDK's own handlers (login, callback, logout, checkout). */
const sdk = (make) => (c) => (ox() ? make(ox())(c) : off(c));

api.get('/auth/login', sdk((o) => o.auth.login()));
api.get('/auth/callback', sdk((o) => o.auth.callback()));
api.post('/auth/logout', sdk((o) => o.auth.logout()));
// /api/billing/checkout?product=pro_monthly: creates the payment and sends the user to pay.
api.get('/billing/checkout', sdk((o) => o.billing.checkout()));

api.get('/hello', (c) =>
  c.json({
    message: 'Hello from the Hono API',
    environment: process.env.OXARIUM_ENVIRONMENT ?? 'local',
    // Set by the platform when the environment has a database; the value is never returned.
    database: process.env.DATABASE_URL ? 'configured' : 'none',
  }),
);

// Who is signed in and whether they paid.
api.get('/me', async (c) => {
  if (!ox()) return c.json({ signIn: false, user: null });
  const user = await ox().auth.getUser(c);
  if (!user) return c.json({ signIn: true, user: null });
  const pro = await ox().billing.hasAccess(user, ENTITLEMENT);
  return c.json({ signIn: true, user: { email: user.email, name: user.name }, pro });
});

// A paid feature: signed out 401, without the entitlement 402.
api.get('/pro', async (c) => {
  if (!ox()) return off(c);
  const user = await ox().auth.requireUser(c);
  if (!(await ox().billing.hasAccess(user, ENTITLEMENT))) return c.json({ code: 'upgrade_required' }, 402);
  return c.json({ message: `Pro feature for ${user.email}` });
});

app.onError((error, c) => {
  // Signed out: the SDK's own answer (401 for API calls).
  if (isOxariumError(error) && error.response) return error.response;
  console.error(error);
  return c.json({ code: 'internal' }, 500);
});
