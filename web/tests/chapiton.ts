import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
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
	/** The one in the log. */
	code: string;
	/** Without it, the tests of the passkeys and of the invitations are skipped. */
	knowsPasskeys: boolean;
	stop: () => Promise<void>;
}

async function freePort() {
	const probe = createServer().listen(0, '127.0.0.1');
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
	const port = await freePort();
	const server = spawn(program, {
		env: { CHAPITON_LISTEN: `127.0.0.1:${port}`, CHAPITON_DATA: folder, NO_COLOR: '1' }
	});
	const code = await setupCode(server);
	const proxied = `http://127.0.0.1:${port}`;
	const page = await preview({
		root: fileURLToPath(new URL('..', import.meta.url)),
		logLevel: 'error',
		preview: { host: '127.0.0.1', port: await freePort(), proxy: { '/api': proxied } }
	});
	const challenge = await fetch(`${proxied}/api/v1/passkeys/challenge`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: '{}'
	});
	const { port: pagePort } = page.httpServer.address() as AddressInfo;
	return {
		origin: `http://localhost:${pagePort}`,
		bareOrigin: `http://127.0.0.1:${pagePort}`,
		code,
		knowsPasskeys: challenge.ok,
		async stop() {
			await page.close();
			if (server.exitCode === null) {
				server.kill();
				await once(server, 'exit');
			}
		}
	};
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
		async count() {
			const all = await browser.send('WebAuthn.getCredentials', { authenticatorId });
			return all.credentials.length;
		}
	};
}
