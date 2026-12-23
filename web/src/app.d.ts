import type { User } from '#lib/api/account.ts';

declare global {
	namespace App {
		interface PageData {
			/** Whoever is signed in. */
			user?: User;
		}

		/** A step inside of a page: the browser goes back through them. Not with
		 * `shallow`: the way back would then keep the page that came after. */
		interface PageState {
			step?: 'account' | 'password' | 'form' | 'names' | 'link';
		}
	}
}

export {};
