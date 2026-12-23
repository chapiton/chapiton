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
