import { redirect } from '@sveltejs/kit';
import { setup } from '#lib/api/account.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch }) => {
	const { needed } = await setup(fetch);
	if (!needed) redirect(307, '/sign-in');
};
