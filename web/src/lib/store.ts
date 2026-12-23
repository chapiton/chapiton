// What this device remembers. The page must work without it: a private window
// forgets everything, and some refuse it.

const place = (key: string) => `chapiton.${key}`;

export function read<T>(key: string, otherwise: T): T {
	try {
		return JSON.parse(localStorage.getItem(place(key))!) ?? otherwise;
	} catch {
		return otherwise;
	}
}

/** Whether another tab wrote this. */
export const isWritten = (event: StorageEvent, key: string) => event.key === place(key);

export function write(key: string, value: unknown) {
	try {
		localStorage.setItem(place(key), JSON.stringify(value));
	} catch {
		// Full or refused: it will be asked again next time.
	}
}
