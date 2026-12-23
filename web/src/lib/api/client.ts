import { redirect } from '@sveltejs/kit';
import { navigating } from '$app/state';
import { askForProof } from '#lib/proof.svelte.ts';

/** Empty when the server itself sends this page. The phone app will need its
 * full address: every call must go through this file. */
const server: string = import.meta.env.VITE_SERVER ?? '';

/** What the server said, when it did not do what was asked. */
export class ApiError extends Error {
	/** Of HTTP. 0 when the server did not answer. */
	readonly status: number;
	/** A word that the page turns into a sentence, such as `last_way_in`. Often empty. */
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

/** Errors that the server says with a sentence only. */
const reasons: Record<string, string> = {
	'sign in first': 'signed_out',
	'wrong code: it is in the log of the server': 'code'
};

/** Somebody who is not signed in any more signs in, then comes back here. */
function signInFirst(): never {
	const { pathname, search } = navigating.to?.url ?? location;
	const here = pathname + search;
	redirect(307, here === '/' ? '/sign-in' : `/sign-in?${new URLSearchParams({ to: here })}`);
}

async function call<T>(
	method: string,
	path: string,
	body?: unknown,
	fetcher: typeof fetch = fetch
): Promise<T> {
	const options: RequestInit = { method };
	if (body !== undefined) {
		options.headers = { 'content-type': 'application/json' };
		options.body = JSON.stringify(body);
	}
	const response = await fetcher(`${server}/api/v1${path}`, options).catch(() => null);
	if (response?.status === 204) return undefined as T;
	const answer = await response?.json().catch(() => null);
	// Without JSON, the answer comes from what stands in front of the server.
	if (!response || !answer) throw new ApiError(0, 'no answer');
	if (response.ok) return answer;
	const { error, reason = reasons[error] } = answer;
	if (reason === 'signed_out') signInFirst();
	if (reason === 'proof') {
		await askForProof();
		return call(method, path, body, fetcher);
	}
	throw new ApiError(response.status, error, reason);
}

type Method = 'POST' | 'PUT' | 'PATCH' | 'DELETE';

// `fetcher` is the `fetch` that a `load` function gets.

export const get = <T>(path: string, fetcher?: typeof fetch) =>
	call<T>('GET', path, undefined, fetcher);

export const send = <T = void>(
	method: Method,
	path: string,
	body?: unknown,
	fetcher?: typeof fetch
) => call<T>(method, path, body, fetcher);
