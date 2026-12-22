// The drawing in app.html: it is on screen before any script runs.
const splash = document.getElementById('splash')!;

/** Milliseconds until the book is drawn and the tongue has come down. */
const DRAWN = 1300;

const show = () => (splash.dataset.state = 'loading');
const hide = () => (splash.dataset.state = 'off');

/** The app can be used: lets the first drawing end, unless the user acts. */
export function start() {
	const [drawing] = splash.getAnimations({ subtree: true });
	// None with "reduce motion": nothing to wait for.
	if (!drawing) return void hide();
	const left = Math.max(0, DRAWN - Number(drawing.currentTime));
	setTimeout(hide, left);
	const signal = AbortSignal.timeout(left);
	addEventListener('pointerdown', hide, { signal });
	addEventListener('keydown', hide, { signal });
}

/** Shows the drawing again if the next page is slow. Returns how to stop. */
export function wait() {
	const timer = setTimeout(show, 400);
	return () => {
		clearTimeout(timer);
		hide();
	};
}
