import { checkout, login, logout } from '@oxarium/sdk/client';
import './style.css';

// The product the Upgrade button sells (the API's PRODUCT).
const PRODUCT = 'pro_monthly';
// The API answers under /api of this page's own hostname (oxarium.toml: mount).
const routes = { login: '/api/auth/login', logout: '/api/auth/logout', checkout: '/api/billing/checkout' };
const $ = (id) => document.getElementById(id);

async function load() {
  const response = await fetch('/api/me');
  const me = response.ok ? await response.json() : { signIn: false, user: null };
  $('off').hidden = me.signIn;
  $('sign-in').hidden = !me.signIn || Boolean(me.user);
  $('sign-out').hidden = !me.user;
  $('upgrade').hidden = !me.user || me.pro;
  $('pro').hidden = !me.user || !me.pro;
  $('title').textContent = me.user ? (me.user.name ?? me.user.email) : 'Vite + Hono on Oxarium';
}

$('sign-in').onclick = () => login({ returnTo: location.href, routes });
$('sign-out').onclick = () => logout({ routes });
$('upgrade').onclick = () => checkout(PRODUCT, { routes });
$('pro').onclick = async () => {
  const response = await fetch('/api/pro');
  const body = await response.json();
  $('message').textContent = response.ok ? body.message : body.code;
  if (response.status === 402) await load();
};

load();
