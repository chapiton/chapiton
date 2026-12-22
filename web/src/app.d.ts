declare global {
	namespace App {
		interface PageData {
			/** Shown in the browser tab, before the name of the app. */
			title?: string;
		}
	}
}

export {};
