import type { User } from '#lib/api/account.ts';
import { read, write } from '#lib/store.ts';

/** Somebody who came in on this device. */
export interface Known {
	id: number;
	name: string;
	/** Their passkey on this device. */
	passkey?: string;
	/** They were asked once whether they want one: never again. */
	asked?: boolean;
}

export const known = () => read<Known[]>('people', []);

export function remember(
	{ id, name }: Pick<User, 'id' | 'name'>,
	more: Omit<Known, 'id' | 'name'> = {}
) {
	const people = known();
	const found = people.find((person) => person.id === id);
	if (found) Object.assign(found, { name }, more);
	else people.push({ id, name, ...more });
	write('people', people);
}

/** On this device only: the account is not touched. */
export const forget = (id: number) =>
	write(
		'people',
		known().filter((person) => person.id !== id)
	);
