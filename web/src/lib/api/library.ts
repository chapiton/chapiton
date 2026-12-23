import { get } from './client.ts';

export interface Library {
	id: number;
	name: string;
	items: number;
}

export interface Item {
	id: number;
	title: string;
	author: string;
	duration_ms: number;
	size: number;
}

export interface Page {
	items: Item[];
	next: string | null;
}

export type Sort = 'title' | 'added';

export const libraries = (fetcher?: typeof fetch) => get<Library[]>('/libraries', { fetcher });

export function items(
	library: number,
	{ sort, after, limit = 50 }: { sort: Sort; after?: string | null; limit?: number },
	fetcher?: typeof fetch
) {
	const query = new URLSearchParams({ sort, limit: String(limit) });
	if (after) query.set('after', after);
	return get<Page>(`/libraries/${library}/items?${query}`, { fetcher });
}

export const search = (q: string, fetcher?: typeof fetch) =>
	get<{ books: Item[] }>(`/search?${new URLSearchParams({ q })}`, { fetcher });
