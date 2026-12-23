import { passkeys, sessions } from '#lib/api/account.ts';
import { invitations, people } from '#lib/api/people.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, fetch }) => {
	const { user } = await parent();
	const isAdmin = user.role === 'admin';
	const [keys, devices, waiting, everybody] = await Promise.all([
		passkeys(fetch),
		sessions(fetch),
		// Only an administrator may ask for these.
		isAdmin ? invitations(fetch) : [],
		isAdmin ? people(fetch) : []
	]);
	const admins = everybody.filter(({ role, disabled }) => role === 'admin' && !disabled);
	return {
		keys,
		devices,
		invitations: waiting.filter(({ from }) => from === user.name),
		/** Nobody else could send them a new link. */
		alone: admins.length === 1
	};
};
