import { call, expect, goBack, password, setUp, test } from './chapiton.ts';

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
	await page.getByRole('button', { name: 'Zoé' }).click();
	await page.getByRole('button', { name: 'Se déconnecter' }).click();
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
	test.skip(!chapiton.knowsPasskeys, 'this server does not know the page of the account');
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
	test.skip(!chapiton.knowsPasskeys, 'this server does not know the page of the account');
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
