import { invitations, people } from '#lib/api/people.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch }) => {
	const [everybody, waiting] = await Promise.all([people(fetch), invitations(fetch)]);
	return { people: everybody.length, waiting: waiting.length };
};
