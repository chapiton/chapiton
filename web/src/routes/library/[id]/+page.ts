import { error } from '@sveltejs/kit';
import { items, libraries } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, fetch }) => {
	const id = Number(params.id);
	const library = (await libraries(fetch)).find((library) => library.id === id);
	if (!library) error(404);
	return { library, first: await items(id, null, fetch) };
};
