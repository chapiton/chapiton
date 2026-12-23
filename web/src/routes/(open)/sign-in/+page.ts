import { redirect } from '@sveltejs/kit';
import { setup, whoIsIn } from '#lib/api/account.ts';
import { destination } from '#lib/back.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ url, fetch }) => {
	// A server without any account has nobody to sign in.
	const { needed } = await setup(fetch);
	if (needed) redirect(307, '/setup');
	if (await whoIsIn(fetch)) redirect(307, destination(url));
};
