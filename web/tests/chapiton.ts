import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { createServer as createWebServer } from 'node:http';
import { createServer } from 'node:net';
import type { AddressInfo } from 'node:net';
import { fileURLToPath } from 'node:url';
import { expect, test as base, type Page } from '@playwright/test';
import { preview } from 'vite';

/** Another server: `CHAPITON_BIN=/path/to/chapiton pnpm test`. */
const program =
	process.env.CHAPITON_BIN ??
	fileURLToPath(new URL('../../target/debug/chapiton', import.meta.url));

export const password = 'un essai de phrase';

export interface Chapiton {
	/** The address of the page, with a name: passkeys work there. */
	origin: string;
	/** The same page without a name. */
	bareOrigin: string;
	/** The last one in the log. */
	code: string;
	/** Only before the first account: then there is no code to wait for. */
	restart: () => Promise<void>;
	stop: () => Promise<void>;
}

/** Free on every address: "localhost" is `127.0.0.1` and `::1`. */
async function freePort() {
	const probe = createServer().listen(0);
	await once(probe, 'listening');
	const { port } = probe.address() as AddressInfo;
	probe.close();
	return port;
}

function setupCode(server: ChildProcess) {
	return new Promise<string>((resolve, reject) => {
		let log = '';
		const read = (part: Buffer) => {
			log += part;
			const code = /enter this code: (\S+)/.exec(log)?.[1];
			if (code) resolve(code);
		};
		server.stdout?.on('data', read);
		server.stderr?.on('data', read);
		server.once('error', reject);
		server.once('exit', () => reject(new Error(`the server stopped:\n${log}`)));
	});
}

async function start(folder: string): Promise<Chapiton> {
	if (!existsSync(program)) throw new Error(`no server at ${program}: give one in CHAPITON_BIN`);
	const listen = `127.0.0.1:${await freePort()}`;
	const launch = () =>
		spawn(program, {
			env: { CHAPITON_LISTEN: listen, CHAPITON_DATA: folder, NO_COLOR: '1' }
		});
	const end = async () => {
		if (server.exitCode !== null) return;
		server.kill();
		await once(server, 'exit');
	};
	let server = launch();
	const code = await setupCode(server);
	const page = await preview({
		root: fileURLToPath(new URL('..', import.meta.url)),
		logLevel: 'error',
		preview: {
			host: '127.0.0.1',
			port: await freePort(),
			proxy: { '/api': `http://${listen}` }
		}
	});
	const { port } = page.httpServer.address() as AddressInfo;
	// "localhost" is first `::1`. With nobody there, the system may give a connection the port
	// that it looks for: it then talks to itself, once in some ten thousand connections.
	const second = createWebServer((...both) => page.httpServer.emit('request', ...both))
		.on('error', () => {})
		.listen(port, '::1');
	const chapiton: Chapiton = {
		origin: `http://localhost:${port}`,
		bareOrigin: `http://127.0.0.1:${port}`,
		code,
		async restart() {
			await end();
			server = launch();
			chapiton.code = await setupCode(server);
		},
		async stop() {
			second.close();
			second.closeAllConnections();
			await page.close();
			await end();
		}
	};
	return chapiton;
}

interface Fixtures {
	/** A server that nobody used yet, with the page in front of it, for each test. */
	chapiton: Chapiton;
	baseURL: string;
	/** The same page on the device of somebody else. */
	visitor: Page;
}

export const test = base.extend<Fixtures>({
	chapiton: async ({}, use, info) => {
		const chapiton = await start(info.outputPath('data'));
		await use(chapiton);
		await chapiton.stop();
	},
	baseURL: ({ chapiton }, use) => use(chapiton.origin),
	visitor: async ({ browser }, use) => {
		const context = await browser.newContext();
		await use(await context.newPage());
		await context.close();
	}
});

export { expect } from '@playwright/test';

/** Calls the server with the cookie of this page. */
export async function call<T>(page: Page, method: string, path: string, data?: unknown) {
	const response = await page.request.fetch(`/api/v1${path}`, { method, data });
	if (!response.ok()) throw new Error(`${method} ${path}: ${await response.text()}`);
	return (response.status() === 204 ? undefined : await response.json()) as T;
}

/** Makes the first account, and signs this page in, without the forms. */
export const setUp = (page: Page, { code }: Chapiton, name = 'Zoé') =>
	call(page, 'POST', '/setup', { code, name, password });

/** The way back, to its end: only then does the new title get the focus. The page
 * before may have the same one, and would be taken for the new one. */
export async function goBack(page: Page) {
	await page.evaluate(() => (document.activeElement as HTMLElement).blur());
	await page.goBack();
	await expect(page.locator('h1')).toBeFocused();
}

/** A device that asks for no face and no finger. Its owner can also close the
 * window of the system, or not be recognised: the browser says the same. */
export async function addAuthenticator(page: Page) {
	const browser = await page.context().newCDPSession(page);
	await browser.send('WebAuthn.enable');
	const { authenticatorId } = await browser.send('WebAuthn.addVirtualAuthenticator', {
		options: {
			protocol: 'ctap2',
			transport: 'internal',
			hasResidentKey: true,
			hasUserVerification: true,
			isUserVerified: true
		}
	});
	return {
		refuse: (refuses: boolean) =>
			browser.send('WebAuthn.setUserVerified', { authenticatorId, isUserVerified: !refuses }),
		/** The names of the passkeys that it keeps. */
		async names() {
			const all = await browser.send('WebAuthn.getCredentials', { authenticatorId });
			return all.credentials.map(({ userName }) => userName);
		}
	};
}

/** Shows who is there, with the password. */
export async function prove(page: Page) {
	const proof = page.getByRole('dialog', { name: 'C’est bien vous ?' });
	await proof.getByLabel('Mot de passe').fill(password);
	await proof.getByRole('button', { name: 'Continuer' }).click();
}

/** Says for the server how long it still takes the last proof. A new one is good for
 * ten minutes. */
export async function sayProof(page: Page, minutes: number) {
	const after = (minutes: number) => Date.now() + minutes * 60_000;
	let until = minutes ? after(minutes) : null;
	await page.route('**/api/v1/me/proof', async (route) => {
		if (route.request().method() === 'GET') return route.fulfill({ json: { until } });
		await route.continue();
		const response = await route.request().response();
		if (response?.ok()) until = after(10);
	});
}

/** In the page of the account, soon after the sign-in. */
export async function addPasskey(page: Page) {
	await sayProof(page, 10);
	await page.getByRole('button', { name: 'Ajouter une clé d’accès' }).click();
	await expect(page.getByRole('button', { name: /^Retirer/ })).toBeVisible();
}

/** Returns the code of the new link. */
export async function invite(page: Page, whom: { name: string } | { user: number }) {
	const { code } = await call<{ code: string }>(page, 'POST', '/invitations', whom);
	return code;
}

/** Jeanne has an account, and `hers` is signed in to it. */
export async function addJeanne(page: Page, hers: Page) {
	const code = await invite(page, { name: 'Jeanne' });
	await call(hers, 'POST', '/invitation', { code, name: 'Jeanne', password });
}
