export const dynamic = 'force-dynamic';

export function GET() {
  return Response.json({
    message: 'Hello from a Next.js route handler',
    environment: process.env.OXARIUM_ENVIRONMENT ?? 'local',
    // Set by the platform when the environment has a database; the value is never returned.
    database: process.env.DATABASE_URL ? 'configured' : 'none',
  });
}
