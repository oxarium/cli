// Rendered on the server for every request, so it shows the environment it runs in.
export const dynamic = 'force-dynamic';

export default function Home() {
  const environment = process.env.OXARIUM_ENVIRONMENT ?? 'local';
  return (
    <main>
      <h1>Next.js on Oxarium</h1>
      <p>
        Environment: <strong>{environment}</strong>
      </p>
      <p>
        Rendered at <time>{new Date().toISOString()}</time>
      </p>
      <ul>
        <li>
          <a href="/api/hello">/api/hello</a>: a route handler
        </li>
        <li>
          <a href="/api/health">/api/health</a>: the health check
        </li>
      </ul>
    </main>
  );
}
