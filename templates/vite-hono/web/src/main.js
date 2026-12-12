import './style.css';

// Set at build time (oxarium.toml: build_env). Locally: VITE_API_URL=http://localhost:8080 npm run dev
const apiUrl = import.meta.env.VITE_API_URL;
const output = document.querySelector('#api');

async function load() {
  if (!apiUrl) {
    output.textContent = 'Set VITE_API_URL to the URL of the api service and deploy again.';
    return;
  }
  try {
    const response = await fetch(new URL('/hello', apiUrl));
    const body = await response.json();
    output.textContent = `${body.message} (${body.environment})`;
  } catch (error) {
    output.textContent = `The API at ${apiUrl} did not answer: ${error.message}`;
  }
}

load();
