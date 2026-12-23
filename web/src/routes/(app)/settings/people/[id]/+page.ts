import { error } from '@sveltejs/kit';
import { people } from '#lib/api/people.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params, parent, fetch }) => {
	await parent();
	const person = (await people(fetch)).find(({ id }) => id === Number(params.id));
	if (!person) error(404);
	return { person };
};
