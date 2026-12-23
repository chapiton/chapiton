/** Long enough to read a few words twice. */
const SHOWN_MS = 8000;

/** Drawn by the first layout. */
export const message = $state({ text: '' });

let timer: ReturnType<typeof setTimeout>;

/** Says that an action was done. The page itself must show it too, and before
 * this: somebody who looks away does not see the message. */
export function say(text: string) {
	message.text = text;
	clearTimeout(timer);
	timer = setTimeout(() => (message.text = ''), SHOWN_MS);
	// The button that was pressed may be gone: the keyboard goes on from the title.
	if (document.activeElement === document.body) {
		document.querySelector('h1')?.focus({ preventScroll: true });
	}
}
