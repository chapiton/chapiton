import { redirect } from '@sveltejs/kit';
import { lookAtInvitation, whoIsIn } from '#lib/api/account.ts';
import { ApiError } from '#lib/api/client.ts';
import type { PageLoad } from './$types';
import { takeCode } from './code.ts';

export const load: PageLoad = async ({ fetch }) => {
	const code = takeCode();
	const user = await whoIsIn(fetch);
	// Somebody who used it, and went back.
	if (!code && user) redirect(307, '/');
	try {
		return { code, user, invitation: await lookAtInvitation(code, fetch) };
	} catch (error) {
		if (error instanceof ApiError && error.status === 404) return { code, user, invitation: null };
		throw error;
	}
};
