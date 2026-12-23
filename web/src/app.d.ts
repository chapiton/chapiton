import type { User } from '#lib/api/account.ts';

declare global {
	namespace App {
		interface PageData {
			/** Whoever is signed in. */
			user?: User;
		}

		/** A step inside of a page: the browser goes back through them. */
		interface PageState {
			step?: 'account' | 'password' | 'form' | 'link';
		}
	}
}

export {};
