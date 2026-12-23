import { isRedirect } from '@sveltejs/kit';
import { device } from '#lib/device.ts';
import type { Assertion, NewPasskey } from '#lib/passkeys.ts';
import { proved } from '#lib/proof.svelte.ts';
import { ApiError, ask, get, send } from './client.ts';

type Fetch = typeof fetch;

export interface User {
	id: number;
	name: string;
	role: 'admin' | 'listener';
	has_password: boolean;
}

interface SignedIn {
	user: User;
}

/** What the system needs to make a passkey, or to use one. */
export interface Challenge {
	challenge: string;
	/** The number of the account for the device. It says nothing about the person. */
	handle: string;
	/** The passkeys that this account already has. */
	exclude?: string[];
}

/** How somebody will come in from now on. */
export type NewWayIn = { password: string } | { passkey: NewPasskey };

export interface Invitation {
	/** Who made it. */
	from: string;
	name: string;
	/** For somebody who has an account and lost their way in. */
	account: boolean;
}

export interface Passkey {
	id: number;
	name: string;
	/** The address where it works, such as `https://books.example.org`. */
	origin: string;
	created_at: number;
	last_used_at: number | null;
}

export interface Session {
	id: number;
	device: string;
	last_seen_at: number;
	/** The one that asks. */
	current: boolean;
}

/** Notes when the person last showed who they are. */
async function proving<T>(answer: Promise<T>) {
	const received = await answer;
	proved();
	return received;
}

// Without an account

export const setup = (fetcher?: Fetch) => get<{ needed: boolean }>('/setup', { fetcher });

/** Without a name the server makes no account: it looks at the code, which comes
 * first, then refuses the name. Nobody makes a passkey for a wrong code. */
export const checkCode = (code: string) =>
	ask('/setup', { code, name: '', password: '' }).catch((error) => {
		const refusesTheName = error instanceof ApiError && error.status === 400;
		if (!refusesTheName || error.reason === 'wrong_code') throw error;
	});

export const challenge = () => ask<Challenge>('/passkeys/challenge', {});

export const setUp = (code: string, name: string, way: NewWayIn) =>
	proving(send<SignedIn>('POST', '/setup', { code, name, device, ...way }));

export const signIn = (way: { name: string; password: string } | { passkey: Assertion }) =>
	proving(ask<SignedIn>('/session', { device, ...way }));

export const lookAtInvitation = (code: string, fetcher?: Fetch) =>
	ask<Invitation>('/invitation/look', { code }, { fetcher });

export const acceptInvitation = (code: string, name: string, way: NewWayIn) =>
	proving(send<SignedIn>('POST', '/invitation', { code, name, device, ...way }));

// Signed in

export const me = (fetcher?: Fetch) => get<User>('/me', { fetcher });

/** For the pages where people arrive: whoever is in has nothing to do there. */
export async function isSignedIn(fetcher?: Fetch) {
	try {
		await me(fetcher);
		return true;
	} catch (error) {
		// To the sign-in.
		if (isRedirect(error)) return false;
		throw error;
	}
}

export const signOut = () => send('DELETE', '/session');

export const passkeys = (fetcher?: Fetch) => get<Passkey[]>('/me/passkeys', { fetcher });

/** For a new passkey, or to prove who is there. */
export const myChallenge = () => ask<Challenge>('/me/passkeys/challenge', {});

export const addPasskey = (passkey: NewPasskey) => send<Passkey>('POST', '/me/passkeys', passkey);

export const removePasskey = (id: number) => send('DELETE', `/me/passkeys/${id}`);

export const prove = (way: { password: string } | { passkey: Assertion }) =>
	proving(ask('/me/proof', way));

/** `current` is left out by somebody who has no password yet. */
export const changePassword = (change: { current?: string; new: string }) =>
	send('POST', '/me/password', change);

export const sessions = (fetcher?: Fetch) => get<Session[]>('/me/sessions', { fetcher });

export const endSession = (id: number) => send('DELETE', `/me/sessions/${id}`);
