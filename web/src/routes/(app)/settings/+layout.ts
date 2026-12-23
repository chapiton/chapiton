import { error } from '@sveltejs/kit';
import type { LayoutLoad } from './$types';

/** The server refuses the calls too: this only says it before. Every page below
 * waits for it with `await parent()`: without it, they all load at the same time. */
export const load: LayoutLoad = async ({ parent }) => {
	const { user } = await parent();
	if (user.role !== 'admin') error(403);
};
