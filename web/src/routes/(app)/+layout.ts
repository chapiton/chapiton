import { me } from '#lib/api/account.ts';
import { displayFor } from '#lib/display.svelte.ts';
import { remember } from '#lib/known.ts';
import type { LayoutLoad } from './$types';

/** Whoever is not signed in goes to the sign-in: see `api/client.ts`. */
export const load: LayoutLoad = async ({ fetch }) => {
	const user = await me(fetch);
	displayFor(user.id);
	remember(user);
	return { user };
};
