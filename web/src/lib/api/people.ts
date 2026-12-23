import type { User } from './account.ts';
import { get, send } from './client.ts';

export interface Person extends User {
	disabled: boolean;
	last_seen_at: number | null;
}

export interface Invitation {
	id: number;
	/** As the administrator typed it. May be empty. */
	name: string;
	/** The account that it is a new way in for, or null for a new person. */
	user: number | null;
	/** The name of the administrator who made it. */
	from: string;
	expires_at: number;
}

export const people = (fetcher?: typeof fetch) => get<Person[]>('/users', { fetcher });

export const setDisabled = (id: number, disabled: boolean) =>
	send<Person>('PATCH', `/users/${id}`, { disabled });

export const removePerson = (id: number) => send('DELETE', `/users/${id}`);

export const invitations = (fetcher?: typeof fetch) =>
	get<Invitation[]>('/invitations', { fetcher });

/** The code is never given again. */
export const invite = (whom: { name: string } | { user: number }) =>
	send<Invitation & { code: string }>('POST', '/invitations', whom);

export const cancelInvitation = (id: number) => send('DELETE', `/invitations/${id}`);
