/** Set while the server asks who is there. The layout of the app then draws
 * `Proof.svelte`, above whatever is open. */
export const proof: { answer?: (given: boolean) => void } = $state({});

/** For `api/client.ts`. Fails like a window that somebody closes. */
export const askForProof = () =>
	new Promise<void>((resolve, reject) => {
		proof.answer = (given) => {
			proof.answer = undefined;
			if (given) resolve();
			else reject(new DOMException('no proof', 'AbortError'));
		};
	});
