/** Long enough to read a few words twice. */
const SHOWN_MS = 8000;

/** Drawn by the first layout. */
export const message = $state({ text: '' });

let timer: ReturnType<typeof setTimeout>;

/** Says that an action was done. The page itself must show it too: somebody who
 * looks away does not see this. */
export function say(text: string) {
	message.text = text;
	clearTimeout(timer);
	timer = setTimeout(() => (message.text = ''), SHOWN_MS);
}
