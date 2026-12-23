import { read, write } from '#lib/store.ts';

/** How somebody likes the page. Each line is an attribute of `<html>` for the
 * style sheets, such as `data-contrast="more"`. */
export interface Display {
	text: 'usual' | 'large' | 'largest';
	colours: 'light' | 'dark' | 'auto';
	contrast: 'usual' | 'more';
	motion: 'usual' | 'less';
	simple: 'no' | 'yes';
}

/** As in app.css. */
export const textScale = { usual: 1, large: 1.2, largest: 1.45 };

const systemAsks = (wish: string) => matchMedia(`(prefers-${wish})`).matches;

/** For whoever chose nothing: what the system says. */
const usual = (): Display => ({
	text: 'usual',
	colours: 'auto',
	contrast: systemAsks('contrast: more') ? 'more' : 'usual',
	motion: systemAsks('reduced-motion: reduce') ? 'less' : 'usual',
	simple: 'no'
});

const place = (person: number) => `display.${person}`;

let person = 0;
export const display: Display = $state(usual());

/** Changes the page to what this person chose on this device. */
export function displayFor(id: number) {
	person = id;
	Object.assign(display, usual(), read(place(id), {}));
	Object.assign(document.documentElement.dataset, display);
	// The bar of the browser above the page. In app.html, light comes first.
	const bars = document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]');
	['light', 'dark'].forEach((colours, index) => {
		const chosen = display.colours === colours ? 'all' : 'not all';
		const system = `(prefers-color-scheme: ${colours})`;
		bars[index].media = display.colours === 'auto' ? system : chosen;
	});
	write('person', id);
	// Read by app.html, before anything is drawn.
	write('display', display);
}

export function choose(change: Partial<Display>) {
	write(place(person), { ...read(place(person), {}), ...change });
	displayFor(person);
}

// The last person, also on the page where they sign in.
displayFor(read('person', 0));
