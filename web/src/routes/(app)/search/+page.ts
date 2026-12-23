import { search } from '#lib/api/library.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ url, fetch }) => {
	const query = url.searchParams.get('q')?.trim() ?? '';
	return { query, books: query ? (await search(query, fetch)).books : [] };
};
