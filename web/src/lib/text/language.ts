export const language = navigator.language.startsWith('fr') ? 'fr' : 'en';

type Texts = Record<string, string | ((...values: never[]) => string)>;

/** In French, these signs never start a line. */
const tie = (text: string) => text.replace(/ (?=[?!:;»])|(?<=«) /g, '\u00a0');

const tied = (text: Texts[string]) =>
	typeof text === 'string' ? tie(text) : (...values: never[]) => tie(text(...values));

/** Both languages side by side: a text that is missing in one of them is an
 * error of the types. Each part of the page has its own file of texts. */
export function inLanguage<T extends Texts>({ fr, en }: { fr: T; en: NoInfer<T> }): T {
	if (language === 'en') return en;
	return Object.fromEntries(Object.entries(fr).map(([name, text]) => [name, tied(text)])) as T;
}

const near = new Intl.RelativeTimeFormat(language, { numeric: 'auto' });

/** "yesterday", "today", or the date. */
export function day(ms: number): string {
	const then = new Date(ms);
	const now = new Date();
	const midnight = (date: Date) => new Date(date).setHours(0, 0, 0, 0);
	const days = Math.round((midnight(then) - midnight(now)) / 86_400_000);
	if (days === 0 || days === -1) return near.format(days, 'day');
	const date = new Intl.DateTimeFormat(language, {
		day: 'numeric',
		month: 'long',
		year: then.getFullYear() === now.getFullYear() ? undefined : 'numeric'
	}).format(then);
	return language === 'fr' ? `le ${date}` : `on ${date}`;
}
