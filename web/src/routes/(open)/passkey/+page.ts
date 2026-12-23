import { me } from '#lib/api/account.ts';
import { displayFor } from '#lib/display.svelte.ts';
import type { PageLoad } from './$types';

/** The first page of somebody who just came in: from here on, this is their device. */
export const load: PageLoad = async ({ fetch }) => {
	const user = await me(fetch);
	displayFor(user.id);
	return { user };
};
