import { error } from '@sveltejs/kit';
import type { LayoutLoad } from './$types';

/** The server refuses the calls too: this only says it before. */
export const load: LayoutLoad = async ({ parent }) => {
	const { user } = await parent();
	if (user.role !== 'admin') error(403);
};
