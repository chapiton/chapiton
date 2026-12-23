import { items, libraries } from '#lib/api/library.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch }) => {
	const filled = (await libraries(fetch)).filter((library) => library.items > 0);
	const shelves = filled.map(async (library) => {
		const page = await items(library.id, { sort: 'added', limit: 20 }, fetch);
		return { library, items: page.items };
	});
	return { shelves: await Promise.all(shelves) };
};
