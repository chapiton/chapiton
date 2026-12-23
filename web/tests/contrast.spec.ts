import type { Page } from '@playwright/test';
import { expect, test } from './chapiton.ts';

/** The colours of app.css: what is drawn, and on what. The tests of the looks
 * measure the texts of each screen, but not the borders nor the focus. */
const pairs: { least: number; drawn: string[]; on: string[] }[] = [
	{ least: 4.5, drawn: ['ink', 'quiet'], on: ['ground', 'raised', 'side'] },
	{ least: 4.5, drawn: ['error'], on: ['ground', 'raised'] },
	{ least: 3, drawn: ['line', 'focus'], on: ['ground', 'raised', 'side'] },
	{ least: 3, drawn: ['flame'], on: ['ground', 'side'] }
];

/** As the browser paints it: red, green and blue, from 0 to 255. */
const colour = (page: Page, token: string) =>
	page.evaluate((token) => {
		document.body.style.outlineColor = `var(--${token})`;
		return getComputedStyle(document.body).outlineColor.match(/\d+/g)!.map(Number);
	}, token);

/** https://www.w3.org/TR/WCAG22/#dfn-relative-luminance */
function luminance(colour: number[]) {
	const [red, green, blue] = colour
		.map((part) => part / 255)
		.map((part) => (part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4));
	return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

function contrast(one: number[], other: number[]) {
	const [dark, light] = [luminance(one), luminance(other)].sort((a, b) => a - b);
	return (light + 0.05) / (dark + 0.05);
}

for (const colorScheme of ['light', 'dark'] as const) {
	for (const wish of ['no-preference', 'more'] as const) {
		test(`the colours, ${colorScheme}, contrast: ${wish}`, async ({ page }) => {
			await page.emulateMedia({ colorScheme, contrast: wish });
			await page.goto('/setup');
			for (const { least, drawn, on } of pairs) {
				for (const token of drawn) {
					for (const ground of on) {
						const measured = contrast(await colour(page, token), await colour(page, ground));
						expect.soft(measured, `${token} on ${ground}`).toBeGreaterThanOrEqual(least);
					}
				}
			}
		});
	}
}
