import './style.css';

// The API answers under /api of this page's own hostname (oxarium.toml: mount). Locally,
// `npm run dev` forwards /api to the api service on port 8080 (vite.config.js).
const output = document.querySelector('#api');

async function load() {
  try {
    const response = await fetch('/api/hello');
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const body = await response.json();
    output.textContent = `${body.message} (${body.environment})`;
  } catch (error) {
    output.textContent = `The API under /api did not answer: ${error.message}`;
  }
}

load();
