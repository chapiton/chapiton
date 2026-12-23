import { passkeys, sessions } from '#lib/api/account.ts';
import { invitations } from '#lib/api/people.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, fetch }) => {
	const { user } = await parent();
	const [keys, devices, waiting] = await Promise.all([
		passkeys(fetch),
		sessions(fetch),
		// Only an administrator has some.
		user.role === 'admin' ? invitations(fetch) : []
	]);
	return { keys, devices, invitations: waiting.filter(({ from }) => from === user.name) };
};
