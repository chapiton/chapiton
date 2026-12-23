import { focusTitle } from '#lib/focus.ts';

/** Drawn by the first layout. `count` makes the same words new: a screen reader
 * would not read them again. */
export const message = $state({ text: '', count: 0 });

/** Long enough to read it twice, slowly. */
const shownFor = (text: string) => Math.max(8000, 100 * text.length);

let timer: ReturnType<typeof setTimeout>;

/** Says that an action was done. The page itself must show it too, and before
 * this: somebody who looks away does not see the message. */
export function say(text: string) {
	message.text = text;
	message.count++;
	clearTimeout(timer);
	timer = setTimeout(() => (message.text = ''), shownFor(text));
	// The button that was pressed may be gone.
	focusTitle();
}
