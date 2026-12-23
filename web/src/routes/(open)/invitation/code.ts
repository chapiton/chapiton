import { redirect } from '@sveltejs/kit';

/** For this tab only: loading the page again does not lose the invitation. */
const PLACE = 'chapiton.invitation';

/** The code leaves the address at once: nobody reads it over a shoulder, and it
 * does not stay in the history. */
export function takeCode() {
	const written = location.hash.slice(1);
	if (written) {
		sessionStorage.setItem(PLACE, written);
		history.replaceState(history.state, '', location.pathname);
		// The router still has the first address, and would write it again.
		redirect(307, location.pathname);
	}
	return sessionStorage.getItem(PLACE) ?? '';
}

export const forgetCode = () => sessionStorage.removeItem(PLACE);
