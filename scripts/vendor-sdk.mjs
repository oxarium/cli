// Bundles @oxarium/sdk into the templates until the package is on npm.
//   node scripts/vendor-sdk.mjs [path to the sdk repository, default ../sdk]
// The SDK's tree must be clean: a template ships what the SDK has committed. Each bundle is one
// self-contained ES module; the templates import it as `@oxarium/sdk` through an alias
// (jsconfig.json paths, vite.config.js resolve.alias, package.json imports), so moving to the
// published package is: delete vendor/, delete the alias, `npm install @oxarium/sdk`.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cli = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const sdk = resolve(process.argv[2] ?? join(cli, '..', 'sdk'));
const git = (...args) => execFileSync('git', ['-C', sdk, ...args], { encoding: 'utf8' }).trim();

const dirty = git('status', '--short', '--', 'src', 'package.json');
if (dirty) {
	console.error(`vendor-sdk: ${sdk} has uncommitted changes:\n${dirty}`);
	process.exit(1);
}
const { version } = JSON.parse(readFileSync(join(sdk, 'package.json'), 'utf8'));
const commit = git('rev-parse', '--short=12', 'HEAD');
const { build } = await import(pathToFileURL(join(sdk, 'node_modules/esbuild/lib/main.js')).href);

const SERVER = 'oxarium-sdk.js';
const CLIENT = 'oxarium-sdk-client.js';
const targets = [
	['nextjs/vendor', 'index.ts', SERVER],
	['nextjs/vendor', 'client.ts', CLIENT],
	['vite-hono/api/vendor', 'index.ts', SERVER],
	['vite-hono/web/vendor', 'client.ts', CLIENT]
];

for (const [dir, entry, file] of targets) {
	const outfile = join(cli, 'templates', dir, file);
	await build({
		entryPoints: [join(sdk, 'src', entry)],
		outfile,
		bundle: true,
		format: 'esm',
		platform: 'neutral',
		target: 'es2022',
		legalComments: 'none',
		banner: {
			js:
				`// @oxarium/sdk ${version} (${commit}), ${entry === 'client.ts' ? 'browser' : 'server'} part, ` +
				'bundled by `node scripts/vendor-sdk.mjs` in the CLI.\n' +
				'// Do not edit. Once @oxarium/sdk is on npm: delete this folder and the alias, then install it.'
		}
	});
	console.log(`vendor-sdk: templates/${dir}/${file}`);
}
console.log(`vendor-sdk: @oxarium/sdk ${version} (${commit})`);
