/** When what had the focus is gone, the keyboard goes on from the title. Whoever
 * does not see the page hears it. A field that is wrong already has the focus. */
export function focusTitle() {
	if (document.activeElement !== document.body) return;
	document.querySelector('h1')?.focus({ preventScroll: true });
}
