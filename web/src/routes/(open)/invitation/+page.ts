import { redirect } from '@sveltejs/kit';
import { isSignedIn, lookAtInvitation } from '#lib/api/account.ts';
import { ApiError } from '#lib/api/client.ts';
import type { PageLoad } from './$types';
import { takeCode } from './code.ts';

export const load: PageLoad = async ({ fetch }) => {
	const code = takeCode();
	// Somebody who used it, and went back.
	if (!code && (await isSignedIn(fetch))) redirect(307, '/');
	try {
		return { code, invitation: await lookAtInvitation(code, fetch) };
	} catch (error) {
		if (error instanceof ApiError && error.status === 404) return { code, invitation: null };
		throw error;
	}
};
