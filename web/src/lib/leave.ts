import { goto } from '$app/navigation';
import { signOut } from '#lib/api/account.ts';

export async function leave() {
	await signOut();
	await goto('/sign-in');
}
