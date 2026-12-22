import { redirect } from '@sveltejs/kit';
import { libraries } from '#lib/api.ts';
import { text } from '#lib/messages.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch }) => {
	const [first] = await libraries(fetch);
	if (first) redirect(307, `/library/${first.id}`);
	return { title: text.library };
};
