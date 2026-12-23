import { redirect } from '@sveltejs/kit';
import { navigating } from '$app/state';
import { askForProof, closed } from '#lib/proof.svelte.ts';

/** Empty when the server itself sends this page. The phone app will need its
 * full address: every call must go through this file. */
const server: string = import.meta.env.VITE_SERVER ?? '';

/** What the server said, when it did not do what was asked. */
export class ApiError extends Error {
	/** Of HTTP. 0 when the server did not answer. */
	readonly status: number;
	/** A word that the page turns into a sentence, such as `last_way_in`. Often empty.
	 * `maybe_done` comes from this file: nobody answered, and it may have been done. */
	readonly reason: string;
	/** In English, for the console: people read the texts of the page. */
	readonly error: string;

	constructor(status: number, error: string, reason = '') {
		super(`${status} ${error}`);
		this.status = status;
		this.error = error;
		this.reason = reason;
	}
}

interface Options {
	/** The `fetch` that a `load` function gets. */
	fetcher?: typeof fetch;
	/** Milliseconds to wait for the answer. A backup, an import or the try of a
	 * program takes longer than the rest. */
	limit?: number;
}

type Method = 'POST' | 'PUT' | 'PATCH' | 'DELETE';

/** Somebody who is not signed in any more signs in, then comes back here. */
function signInFirst(): never {
	const { pathname, search } = navigating.to?.url ?? location;
	const here = pathname + search;
	redirect(307, here === '/' ? '/sign-in' : `/sign-in?${new URLSearchParams({ to: here })}`);
}

async function call<T>(
	method: Method | 'GET',
	path: string,
	body: unknown,
	options: Options,
	silence = ''
): Promise<T> {
	const { fetcher = fetch, limit = 20_000 } = options;
	const { href } = location;
	const request: RequestInit = { method, signal: AbortSignal.timeout(limit) };
	if (body !== undefined) {
		request.headers = { 'content-type': 'application/json' };
		request.body = JSON.stringify(body);
	}
	const response = await fetcher(`${server}/api/v1${path}`, request).catch(() => null);
	if (response?.status === 204) return undefined as T;
	const answer = await response?.json().catch(() => null);
	// Without JSON, the answer comes from what stands in front of the server. Only 405 is
	// its own: an older one does not know this request.
	if (!response || (!answer && response.status !== 405)) {
		throw new ApiError(0, 'no answer', silence);
	}
	if (response.ok) return answer;
	const { error, reason } = answer ?? { error: 'no such request' };
	if (reason === 'signed_out') signInFirst();
	if (reason === 'proof') {
		// Whoever went elsewhere in the meantime does not want it any more.
		if (navigating.to || location.href !== href) throw closed();
		await askForProof();
		return call(method, path, body, options, silence);
	}
	throw new ApiError(response.status, error, reason);
}

export const get = <T>(path: string, options: Options = {}) =>
	call<T>('GET', path, undefined, options);

/** What can be sent twice without harm, but is too private for an address: a
 * question, a sign-in. */
export const ask = <T = void>(path: string, body: unknown, options: Options = {}) =>
	call<T>('POST', path, body, options);

/** Changes something. Without an answer nobody knows whether it was done, so this
 * is never sent again by itself. */
export const send = <T = void>(
	method: Method,
	path: string,
	body?: unknown,
	options: Options = {}
) => call<T>(method, path, body, options, 'maybe_done');
