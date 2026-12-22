import { error } from '@sveltejs/kit';
import { items, libraries, type Sort } from '#lib/api.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, url, fetch }) => {
	const id = Number(params.id);
	const sort: Sort = url.searchParams.get('sort') === 'added' ? 'added' : 'title';
	const all = await libraries(fetch);
	const library = all.find((library) => library.id === id);
	if (!library) error(404);
	const first = await items(id, { sort }, fetch);
	return { title: library.name, libraries: all, library, sort, first };
};
