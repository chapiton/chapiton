import type { Page } from '@playwright/test';
import { addJeanne, call, expect, goBack, password, setUp, test } from './chapiton.ts';

const signOut = async (page: Page, name: string) => {
	await page.getByRole('button', { name }).click();
	await page.getByRole('button', { name: 'Se déconnecter' }).click();
	await expect(page.getByRole('heading', { name: 'Qui écoute ?' })).toBeVisible();
};

/** The limit of time comes forty times sooner. */
const hurry = (page: Page) =>
	page.addInitScript(() => {
		const timeout = AbortSignal.timeout.bind(AbortSignal);
		AbortSignal.timeout = (ms) => timeout(ms / 40);
	});

test('from the code of the log to the home page, with a password', async ({ page, chapiton }) => {
	await page.goto('/library');
	await expect(page).toHaveURL('/setup');
	await expect(page).toHaveTitle('Bienvenue dans Chapiton - Chapiton');

	await page.getByRole('button', { name: 'Continuer' }).click();
	const code = page.getByLabel('Code du journal');
	await expect(code).toBeFocused();
	await expect(code).toHaveAccessibleDescription(/Remplissez ce champ/);
	await code.fill('AAAA-AAAA');
	await code.press('Enter');
	await expect(code).toHaveAccessibleDescription(/Ce n’est pas le bon code/);
	await expect(code).toBeFocused();
	await code.fill(chapiton.code.toLowerCase());
	await code.press('Enter');

	await expect(page.getByRole('heading', { name: 'Créez votre compte' })).toBeFocused();
	await page.getByLabel('Votre nom').fill('Zoé');
	await page.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await expect(page.getByText('Pour le compte de Zoé.')).toBeVisible();
	const field = page.getByLabel('Mot de passe');
	await field.fill('court');
	await field.press('Enter');
	await expect(field).toHaveAccessibleDescription(/Il faut 8 caractères au moins/);
	await field.fill(password);
	await page.getByRole('button', { name: 'Afficher' }).click();
	await expect(field).toHaveAttribute('type', 'text');
	await field.press('Enter');

	await expect(page).toHaveURL('/');
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeFocused();

	// The way back does not lead to the first start any more.
	await goBack(page);
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('the steps of the first start are steps for the way back too', async ({ page, chapiton }) => {
	await page.goto('/setup');
	await page.getByLabel('Code du journal').fill(chapiton.code);
	await page.getByRole('button', { name: 'Continuer' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');
	await page.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await page.getByRole('button', { name: 'Retour' }).click();
	await expect(page.getByLabel('Votre nom')).toHaveValue('Zoé');
	await page.goBack();
	await expect(page.getByLabel('Code du journal')).toHaveValue(chapiton.code);
});

test('a server that was started again between the two steps', async ({ page, chapiton }) => {
	await page.goto('/setup');
	const code = page.getByLabel('Code du journal');
	await code.fill(chapiton.code);
	await page.getByRole('button', { name: 'Continuer' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');
	await page.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await chapiton.restart();
	await page.getByLabel('Mot de passe').fill(password);
	await page.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(code).toHaveAccessibleDescription(/Ce n’est pas le bon code. Prenez le dernier/);
	await expect(code).toBeFocused();

	await code.fill(chapiton.code);
	await code.press('Enter');
	await expect(page.getByLabel('Votre nom')).toHaveValue('Zoé');
	await page.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await page.getByLabel('Mot de passe').fill(password);
	await page.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('a wrong password, then the right one, then back to where they were', async ({
	page,
	chapiton,
	visitor
}) => {
	await setUp(page, chapiton);
	await visitor.goto('/display');
	await expect(visitor).toHaveURL('/sign-in?to=%2Fdisplay');
	await visitor.getByLabel('Votre nom').fill('Zoé');
	const field = visitor.getByLabel('Mot de passe', { exact: true });
	await field.fill('pas celui-là');
	await field.press('Enter');
	await expect(field).toHaveAccessibleDescription(/ne vont pas ensemble/);
	await expect(field).toBeFocused();
	await field.fill(password);
	await field.press('Enter');
	await expect(visitor).toHaveURL('/display');
	// At once, and not to the sign-in, which would only send them here again.
	await visitor.getByRole('button', { name: 'Retour' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

for (const to of ['//example.org/', '/%5Cexample.org/', '/%09/example.org/']) {
	test(`no other site after the sign-in: ${to}`, async ({ page, chapiton, visitor }) => {
		await setUp(page, chapiton);
		await visitor.goto(`/sign-in?to=${to}`);
		await visitor.getByLabel('Votre nom').fill('Zoé');
		await visitor.getByLabel('Mot de passe', { exact: true }).fill(password);
		await visitor.getByRole('button', { name: 'Se connecter' }).click();
		await expect(visitor).toHaveURL('/');
		// The same for whoever is in already.
		await visitor.goto(`/sign-in?to=${to}`);
		await expect(visitor).toHaveURL('/');
	});
}

test('what somebody typed is not there for the next name', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/');
	await signOut(page, 'Zoé');
	await page.getByRole('button', { name: 'Zoé' }).click();
	const field = page.getByLabel('Mot de passe', { exact: true });
	await field.fill('pas celui-là');
	await field.press('Enter');
	await expect(page.getByText('ne vont pas ensemble')).toBeVisible();
	await page.goBack();
	await page.getByRole('button', { name: 'Quelqu’un d’autre' }).click();
	await expect(field).toHaveValue('');
	await expect(page.getByText('ne vont pas ensemble')).toBeHidden();
});

test('too many tries', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await visitor.route('**/api/v1/session', (route) =>
		route.fulfill({ status: 429, json: { error: 'too many tries: wait a moment' } })
	);
	await visitor.goto('/sign-in');
	await visitor.getByLabel('Votre nom').fill('Zoé');
	await visitor.getByLabel('Mot de passe', { exact: true }).fill(password);
	await visitor.getByRole('button', { name: 'Se connecter' }).click();
	await expect(visitor.getByRole('alert').filter({ hasText: 'Trop d’essais' })).toBeVisible();
});

test('signing out, then the way back shows nothing', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/');
	await page.getByRole('link', { name: 'Demandes' }).click();
	await page.getByRole('button', { name: 'Zoé' }).click();
	await page.getByRole('button', { name: 'Se déconnecter' }).click();
	await expect(page.getByRole('heading', { name: 'Qui écoute ?' })).toBeVisible();
	await goBack(page);
	await expect(page.getByRole('heading', { name: 'Qui écoute ?' })).toBeVisible();

	await page.getByRole('button', { name: 'Zoé' }).click();
	await expect(page.getByLabel('Votre nom')).toHaveValue('Zoé');
	await page.goBack();
	await expect(page.getByRole('button', { name: 'Quelqu’un d’autre' })).toBeVisible();
});

test('signed out from another device in the middle of an action', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/account');
	await page.getByRole('button', { name: 'Changer' }).click();
	await page.context().clearCookies();
	await page.getByLabel('Mot de passe actuel').fill(password);
	await page.getByLabel('Nouveau mot de passe').fill('une autre phrase');
	await page.getByRole('button', { name: 'Enregistrer' }).click();
	await expect(page).toHaveURL('/sign-in?to=%2Faccount');
});

test('a new password signs the other devices out', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await call(visitor, 'POST', '/session', { name: 'Zoé', password });
	await page.goto('/account');
	await expect(page.getByRole('button', { name: /^Déconnecter/ })).toBeVisible();
	await page.getByRole('button', { name: 'Changer' }).click();
	await expect(page.getByText('Vos autres appareils devront se connecter')).toBeVisible();
	await expect(page.getByText('Les invitations que vous avez envoyées')).toBeHidden();
	const current = page.getByLabel('Mot de passe actuel');
	await current.fill('pas celui-là');
	await page.getByLabel('Nouveau mot de passe').fill('une autre phrase');
	await page.getByRole('button', { name: 'Enregistrer' }).click();
	await expect(current).toHaveAccessibleDescription(/Ce n’est pas votre mot de passe actuel/);
	await current.fill(password);
	await page.getByRole('button', { name: 'Enregistrer' }).click();
	await expect(page.getByText('Mot de passe enregistré')).toBeVisible();
	await expect(page.getByRole('button', { name: /^Déconnecter/ })).toBeHidden();
	await visitor.goto('/');
	await expect(visitor).toHaveURL('/sign-in');
});

test('a server that stops, then comes back', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.route('**/api/**', (route) => route.abort());
	await page.goto('/');
	await expect(page.getByRole('heading', { name: 'Chapiton ne répond pas' })).toBeVisible();
	await page.unroute('**/api/**');
	await page.getByRole('button', { name: 'Réessayer' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('after the sign-in, the address says which page this is', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.route('**/api/v1/libraries', (route) =>
		route.fulfill({ json: [{ id: 1, name: 'Romans', items: 1 }] })
	);
	const book = { id: 1, title: 'Un titre', author: 'Une autrice', duration_ms: 1, size: 1 };
	await page.route('**/api/v1/libraries/1/items*', (route) =>
		route.fulfill({ json: { items: [book], next: null } })
	);
	await page.goto('/requests');
	await signOut(page, 'Zoé');
	await page.goto('/library/1');
	await page.getByRole('button', { name: 'Zoé' }).click();
	await page.getByLabel('Mot de passe', { exact: true }).fill(password);
	await page.getByRole('button', { name: 'Se connecter' }).click();
	await expect(page.getByRole('heading', { name: 'Romans' })).toBeVisible();
	await expect(page).toHaveURL('/library/1');

	const recent = page.getByRole('link', { name: 'Ajoutés récemment' });
	// Whatever the address bar says.
	await expect(recent).toHaveAttribute('href', '/library/1?sort=added');
	await recent.click();
	await expect(recent).toHaveAttribute('aria-current', 'true');
	await expect(page.getByRole('heading', { name: 'Romans' })).toBeVisible();
	await goBack(page);
	await expect(page).toHaveURL('/library/1');

	// Behind the names of this sign-in, there is the page of the one before.
	await page.goBack();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await expect(page).toHaveURL('/');
});

test('Back and Forward show the page of the address', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/');
	await page.getByRole('link', { name: 'Demandes' }).click();
	await signOut(page, 'Zoé');
	await page.getByRole('button', { name: 'Quelqu’un d’autre' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');
	await page.getByLabel('Mot de passe', { exact: true }).fill(password);
	await page.getByRole('button', { name: 'Se connecter' }).click();
	const title = page.locator('h1');
	await expect(title).toHaveText('Accueil');

	const move = async (way: 'back' | 'forward', path: string, text: string) => {
		await page.evaluate((way) => {
			(document.activeElement as HTMLElement).blur();
			history[way]();
		}, way);
		await expect(title).toBeFocused();
		await expect(title).toHaveText(text);
		await expect(page).toHaveURL(path);
	};
	// The names were in between: whoever is in does not see the same page once more.
	await move('back', '/requests', 'Demandes');
	await move('back', '/', 'Accueil');
	await move('forward', '/requests', 'Demandes');
	await move('forward', '/', 'Accueil');
	await move('forward', '/', 'Accueil');
	await move('back', '/', 'Accueil');
	await move('back', '/requests', 'Demandes');
});

test('Back does not lead out of Chapiton by itself', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/');
	await signOut(page, 'Zoé');
	// The names are the first thing that this tab shows.
	const tab = await page.context().newPage();
	await tab.goto('/sign-in');
	await tab.getByRole('button', { name: 'Zoé' }).click();
	await tab.getByLabel('Mot de passe', { exact: true }).fill(password);
	await tab.getByRole('button', { name: 'Se connecter' }).click();
	await expect(tab.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await tab.evaluate(() => {
		history.back = () => (document.body.dataset.left = 'yes');
	});
	await goBack(tab);
	await expect(tab).toHaveURL('/');
	await expect(tab.locator('body')).not.toHaveAttribute('data-left');
});

test('a longer way back ends at the page that was chosen', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/');
	await signOut(page, 'Zoé');
	await page.getByRole('button', { name: 'Zoé' }).click();
	await page.getByLabel('Mot de passe', { exact: true }).fill(password);
	await page.getByRole('button', { name: 'Se connecter' }).click();
	const title = page.locator('h1');
	await expect(title).toHaveText('Accueil');
	await page.getByRole('link', { name: 'Demandes' }).click();
	await expect(title).toHaveText('Demandes');
	await page.getByRole('link', { name: 'Accueil' }).click();
	await expect(title).toHaveText('Accueil');
	// To the names, from the list that the browser shows when Back is held down.
	await page.evaluate(() => {
		history.back = () => (document.body.dataset.further = 'yes');
		(document.activeElement as HTMLElement).blur();
		history.go(-3);
	});
	await expect(title).toBeFocused();
	await expect(title).toHaveText('Accueil');
	await expect(page).toHaveURL('/');
	await expect(page.locator('body')).not.toHaveAttribute('data-further');
});

test('a name is taken off this device, and nothing else', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/requests');
	await addJeanne(page, page);
	await page.goto('/requests');
	await signOut(page, 'Jeanne');
	const zoe = page.getByRole('button', { name: 'Zoé' });
	const jeanne = page.getByRole('button', { name: 'Jeanne' });

	await page.getByRole('button', { name: 'Enlever un nom' }).click();
	await expect(page.getByText('Le nom part seulement de cet appareil')).toBeVisible();
	await page.getByRole('button', { name: 'Enlever Jeanne' }).press('Enter');
	await expect(page.getByText('Jeanne n’est plus dans la liste')).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Enlever un nom' })).toBeFocused();
	await page.getByRole('button', { name: 'Terminé' }).click();
	await expect(zoe).toBeVisible();
	await expect(jeanne).toBeHidden();
	await page.reload();
	await expect(zoe).toBeVisible();
	await expect(jeanne).toBeHidden();

	// The last one leaves the form. The account is still there.
	await page.getByRole('button', { name: 'Enlever un nom' }).click();
	await page.getByRole('button', { name: 'Enlever Zoé' }).click();
	await page.getByLabel('Votre nom').fill('Jeanne');
	await page.getByLabel('Mot de passe', { exact: true }).fill(password);
	await page.getByRole('button', { name: 'Se connecter' }).click();
	await expect(jeanne).toBeVisible();
});

test('a server that hangs says so', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await hurry(page);
	await page.route('**/api/v1/me', () => {});
	await page.goto('/');
	await expect(page.getByRole('heading', { name: 'Chapiton ne répond pas' })).toBeVisible();
});

test('a change without an answer may have been done', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await call(page, 'POST', '/invitations', { name: 'Marcel' });
	await hurry(page);
	await page.goto('/settings/people');
	let sent = 0;
	await page.route('**/api/v1/invitations/*', () => void sent++);
	await page.getByRole('button', { name: 'Annuler Marcel' }).click();
	await expect(page.getByRole('alert').filter({ hasText: 'C’est peut-être fait' })).toBeVisible();
	expect(sent).toBe(1);
});

test('a sign-in without an answer can be tried again', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await visitor.goto('/sign-in');
	await visitor.route('**/api/v1/session', (route) => route.abort());
	await visitor.getByLabel('Votre nom').fill('Zoé');
	await visitor.getByLabel('Mot de passe', { exact: true }).fill(password);
	await visitor.getByRole('button', { name: 'Se connecter' }).click();
	await expect(visitor.getByRole('alert').filter({ hasText: 'puis réessayez' })).toBeVisible();
});

test('a page that the browser kept asks again who is there', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/requests');
	await expect(page.getByRole('heading', { name: 'Demandes' })).toBeVisible();
	await page.context().clearCookies();
	// The browser of the tests keeps no page: this is what the others say.
	await page.evaluate(() =>
		dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }))
	);
	await expect(page).toHaveURL('/sign-in?to=%2Frequests');
});

test('another tab lets somebody else in', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto('/display');
	const zoe = page.getByRole('button', { name: 'Zoé' });
	const jeanne = page.getByRole('button', { name: 'Jeanne' });
	await page.goto('/requests');
	await expect(zoe).toBeVisible();
	// The same person in two tabs changes nothing.
	await page.evaluate(() => (document.body.dataset.same = 'yes'));
	const other = await page.context().newPage();
	await other.goto('/');
	await expect(other.getByRole('button', { name: 'Zoé' })).toBeVisible();

	await addJeanne(page, other);
	await expect(page.locator('body')).toHaveAttribute('data-same', 'yes');
	// The first page after a password.
	await other.goto('/passkey');
	let loads = 0;
	page.on('load', () => loads++);
	other.on('load', () => loads++);
	await expect(jeanne).toBeVisible();
	await expect(zoe).toBeHidden();
	await expect(page).toHaveURL('/requests');
	// Both go on without a word to each other.
	await other.goto('/requests');
	await expect(other.getByRole('button', { name: 'Jeanne' })).toBeVisible();
	await page.evaluate(() => fetch('/api/v1/me').then((answer) => answer.text()));
	expect(loads).toBeLessThanOrEqual(2);
});

test('without a name, not a word about passkeys', async ({ page, chapiton }) => {
	await page.goto(`${chapiton.bareOrigin}/setup`);
	await page.getByLabel('Code du journal').fill(chapiton.code);
	await page.getByRole('button', { name: 'Continuer' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');
	await expect(page.getByText(/clé d’accès/)).toBeHidden();
	await page.getByLabel('Mot de passe').fill(password);
	await page.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();

	await page.getByRole('button', { name: 'Zoé' }).click();
	await page.getByRole('button', { name: 'Se déconnecter' }).click();
	await expect(page.getByRole('heading', { name: 'Qui écoute ?' })).toBeVisible();
	await page.getByRole('button', { name: 'Zoé' }).click();
	await expect(page.getByLabel('Mot de passe')).toBeVisible();
	await expect(page.getByText(/clé d’accès/)).toBeHidden();
});

test.describe('in English', () => {
	test.use({ locale: 'en-GB' });

	test('every text follows the language of the browser', async ({ page }) => {
		await page.goto('/');
		await expect(page.locator('html')).toHaveAttribute('lang', 'en');
		await expect(page.getByRole('heading', { name: 'Welcome to Chapiton' })).toBeVisible();
	});
});
