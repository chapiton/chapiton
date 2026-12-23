import type { Page } from '@playwright/test';
import { call, expect, password, setUp, test } from './chapiton.ts';

const html = (page: Page) => page.locator('html');

/** The radio itself is hidden: people press its label. */
async function pick(page: Page, name: string) {
	const radio = page.getByRole('radio', { name, exact: true });
	await page.locator('label').filter({ has: radio }).click();
	await expect(radio).toBeChecked();
}

test('what each person chose is there before the first paint', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/display');
	await pick(page, 'Très grande');
	await pick(page, 'Sombre');
	await page.getByRole('switch', { name: 'Affichage simple' }).click();
	await expect(html(page)).toHaveAttribute('data-simple', 'yes');
	await page.getByRole('switch', { name: 'Contraste renforcé' }).click();

	// Without any script of the page: only what app.html does.
	await page.route('**/*.js', (route) => route.abort());
	await page.goto('/display');
	for (const [name, value] of Object.entries({
		text: 'largest',
		colours: 'dark',
		contrast: 'more',
		motion: 'less',
		simple: 'yes'
	})) {
		await expect(html(page)).toHaveAttribute(`data-${name}`, value);
	}
	await page.unroute('**/*.js');

	// The sign-in page keeps it for whoever was there last.
	await page.goto('/');
	await page.getByRole('button', { name: 'Zoé' }).click();
	await page.getByRole('button', { name: 'Se déconnecter' }).click();
	await expect(page.getByRole('heading', { name: 'Qui écoute ?' })).toBeVisible();
	await expect(html(page)).toHaveAttribute('data-text', 'largest');
});

test('two people on one device do not share their choices', async ({ page, chapiton }) => {
	test.skip(!chapiton.knowsPasskeys, 'this server does not know the invitations');
	await setUp(page, chapiton);
	const { code } = await call<{ code: string }>(page, 'POST', '/invitations', { name: '' });
	await page.goto('/display');
	await pick(page, 'Grande');
	await call(page, 'POST', '/invitation', { code, name: 'Jeanne', password });
	await page.goto('/display');
	await expect(html(page)).toHaveAttribute('data-text', 'usual');
	await call(page, 'POST', '/session', { name: 'Zoé', password });
	await page.goto('/display');
	await expect(html(page)).toHaveAttribute('data-text', 'large');
});

test('everything by keyboard, in the order of the eye', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	const order = async (count: number) => {
		const names: string[] = [];
		for (let step = 0; step < count; step++) {
			await page.keyboard.press('Tab');
			names.push(
				await page.evaluate(() => {
					const at = document.activeElement as HTMLInputElement;
					return at.textContent.trim() || at.ariaLabel || '';
				})
			);
		}
		return names;
	};
	await page.setViewportSize({ width: 1440, height: 900 });
	await page.goto('/requests');
	await expect(page.getByRole('heading', { name: 'Demandes' })).toBeVisible();
	const wide = ['Chapiton', 'Accueil', 'Bibliothèque', 'Demandes', 'Chercher un livre', 'Zoé'];
	expect(await order(6)).toEqual(wide);

	// The menu opens, is gone through and closes without a mouse.
	await page.keyboard.press('Enter');
	expect(await order(4)).toEqual([
		'Affichage',
		'Ma connexion',
		'Réglages du serveur',
		'Se déconnecter'
	]);
	await page.keyboard.press('Escape');
	await expect(page.getByRole('link', { name: 'Affichage' })).toBeHidden();
	await expect(page.getByRole('button', { name: 'Zoé' })).toBeFocused();

	await page.setViewportSize({ width: 390, height: 844 });
	await page.reload();
	await expect(page.getByRole('heading', { name: 'Demandes' })).toBeVisible();
	expect(await order(6)).toEqual([
		'Chapiton',
		'Chercher un livre',
		'Zoé, mon compte',
		'Accueil',
		'Bibliothèque',
		'Demandes'
	]);
});

test('the keyboard goes on from the title when its button is gone', async ({ page, chapiton }) => {
	test.skip(!chapiton.knowsPasskeys, 'this server does not know the invitations');
	await setUp(page, chapiton);
	await call(page, 'POST', '/invitations', { name: 'Marcel' });
	await page.goto('/settings/people');
	await page.getByRole('button', { name: 'Annuler Marcel' }).press('Enter');
	await expect(page.getByText('Invitation annulée')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Personnes' })).toBeFocused();
});

test('a switch says whether it is on in the colours of the system', async ({ page, chapiton }) => {
	await page.emulateMedia({ forcedColors: 'active' });
	await setUp(page, chapiton);
	await page.goto('/display');
	const look = async (name: string) =>
		(await page.getByRole('switch', { name }).screenshot()).toString('base64');
	// The tests ask for less motion: this one is on.
	await expect(page.getByRole('switch', { name: 'Moins d’animations' })).toBeChecked();
	expect(await look('Moins d’animations')).not.toBe(await look('Contraste renforcé'));
});

test('the header stays in one line, however long the name', async ({ page, chapiton }) => {
	const name = 'Marie-Antoinette de la Bibliothèque';
	await setUp(page, chapiton, name);
	// The narrowest screens that have the tabs at the top, for each size of text.
	const widths = { usual: 1024, large: 1229, largest: 1485 };
	for (const [text, width] of Object.entries(widths)) {
		await page.setViewportSize({ width, height: 600 });
		await page.goto('/requests');
		await page.evaluate((text) => {
			localStorage.setItem('chapiton.display.1', JSON.stringify({ text }));
		}, text);
		await page.reload();
		await expect(html(page)).toHaveAttribute('data-text', text);
		const middle = async (role: 'link' | 'button', name: string) => {
			const box = await page.getByRole(role, { name }).boundingBox();
			return box!.y + box!.height / 2;
		};
		await expect(page.getByRole('link', { name: 'Demandes' })).toBeVisible();
		const difference = (await middle('button', name)) - (await middle('link', 'Demandes'));
		expect(Math.abs(difference), text).toBeLessThan(2);
	}
});
