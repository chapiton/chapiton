import { read, write } from '#lib/store.ts';

/** Set while the server asks who is there. The first layout then draws
 * `Proof.svelte`, above whatever is open. */
export const proof: { answer?: (given: boolean) => void } = $state({});

/** What the browser says too when somebody closes one of its windows. */
export const closed = () => new DOMException('closed by the person', 'AbortError');

let asked: Promise<void> | undefined;

/** One answer is enough for all those who ask at the same time. */
export function askForProof() {
	asked ??= new Promise<void>((resolve, reject) => {
		proof.answer = (given) => {
			asked = proof.answer = undefined;
			if (given) resolve();
			else reject(closed());
		};
	});
	return asked;
}

/** The server wants a sign-in or a proof of the last ten minutes for a new
 * passkey, and gives five to make it: older than five may come too late. */
const RECENT_MS = 5 * 60_000;

/** After a sign-in or a proof. In the store, as the session is for all the tabs. */
export const proved = () => write('proved', Date.now());

/** For a passkey, which stays on the device even when the server refuses it. */
export async function proveFirst() {
	const age = Date.now() - read('proved', 0);
	if (age < 0 || age > RECENT_MS) await askForProof();
}
