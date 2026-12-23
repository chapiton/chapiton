import { goto } from '$app/navigation';

/** To where the person was, or to `otherwise` when they opened this page
 * directly, or when the browser cannot tell. */
export function goBack(otherwise: string) {
	if (window.navigation?.canGoBack) history.back();
	else goto(otherwise);
}

/** Where to go after the sign-in. Only inside of this page: a link that somebody
 * sends must not lead elsewhere through it. */
export function destination(url: { searchParams: { get(name: string): string | null } }) {
	const to = url.searchParams.get('to') ?? '/';
	return /^\/(?![/\\])/.test(to) ? to : '/';
}
