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

/** Empty when the server itself sends this page. The phone app will need its
 * full address: every call must go through `get`. */
const server: string = import.meta.env.VITE_SERVER ?? '';

async function get<T>(path: string, fetcher: typeof fetch = fetch): Promise<T> {
	const response = await fetcher(`${server}/api/v1${path}`);
	if (!response.ok) throw new Error(`${response.status} ${path}`);
	return response.json();
}

export const libraries = (fetcher?: typeof fetch) => get<Library[]>('/libraries', fetcher);

export function items(
	library: number,
	{ sort, after, limit = 50 }: { sort: Sort; after?: string | null; limit?: number },
	fetcher?: typeof fetch
) {
	const query = new URLSearchParams({ sort, limit: String(limit) });
	if (after) query.set('after', after);
	return get<Page>(`/libraries/${library}/items?${query}`, fetcher);
}
