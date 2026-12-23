import type { Page } from '@playwright/test';
import {
	addAuthenticator,
	addJeanne,
	call,
	expect,
	goBack,
	invite,
	password,
	setUp,
	test
} from './chapiton.ts';

const linkOf = (code: string) => `/invitation#${code}`;

const linkOn = (page: Page) => page.getByText(/\/invitation#/).innerText();

test('somebody new, from the link to the home page', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await page.goto('/settings/people');
	await page.getByRole('button', { name: 'Inviter quelqu’un' }).click();
	await page.getByLabel('Son nom').fill('Jeanne');
	// Twice, as many people do: one invitation is enough.
	await page.getByRole('button', { name: 'Créer le lien' }).dblclick();
	await expect(page.getByRole('heading', { name: 'Le lien pour Jeanne est prêt' })).toBeFocused();
	const link = await linkOn(page);
	await page.getByRole('link', { name: 'Personnes' }).click();
	await expect(page.getByRole('button', { name: 'Annuler Jeanne' })).toHaveCount(1);

	// The code is nowhere to be seen, even before the server answers, and loading
	// the page again keeps it.
	await visitor.route('**/api/v1/invitation/look', () => {});
	await visitor.goto(link);
	await expect(visitor).toHaveURL('/invitation');
	await visitor.unroute('**/api/v1/invitation/look');
	await visitor.reload();
	await expect(visitor.getByRole('heading', { name: /^Zoé vous invite/ })).toBeVisible();
	const name = visitor.getByLabel('Votre nom');
	await expect(name).toHaveValue('Jeanne');

	// A name that is taken does not use the invitation up.
	await name.fill('Zoé');
	await visitor.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await visitor.getByLabel('Mot de passe').fill(password);
	await visitor.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(name).toHaveAccessibleDescription(/Quelqu’un porte déjà ce nom/);
	await name.fill('Jeanne');
	await visitor.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await visitor.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await goBack(visitor);
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();

	// Jeanne is not an administrator.
	await visitor.getByRole('button', { name: 'Jeanne' }).click();
	await expect(visitor.getByRole('link', { name: 'Ma connexion' })).toBeVisible();
	await expect(visitor.getByRole('link', { name: 'Réglages du serveur' })).toBeHidden();
	const calls: string[] = [];
	visitor.on('request', (request) => calls.push(new URL(request.url()).pathname));
	for (const path of ['/settings', '/settings/people', '/settings/people/1']) {
		await visitor.goto(path);
		await expect(
			visitor.getByRole('heading', { name: 'Cette page n’est pas pour vous' })
		).toBeVisible();
	}
	expect(calls).toContain('/api/v1/me');
	expect(calls.filter((path) => /users|invitations/.test(path))).toEqual([]);

	await page.reload();
	await expect(page.getByRole('link', { name: /Jeanne/ })).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Invitations' })).toBeHidden();
});

test('the link goes to another app, or is copied', async ({ page, chapiton }) => {
	await page.addInitScript(() => {
		navigator.share = async ({ url } = {}) => {
			document.title = url ?? '';
		};
	});
	await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
	await setUp(page, chapiton);
	await page.goto('/settings/people');
	await page.getByRole('button', { name: 'Inviter quelqu’un' }).click();
	await page.getByLabel('Son nom').fill('Jeanne');
	await page.getByRole('button', { name: 'Créer le lien' }).click();
	const link = await linkOn(page);
	await page.getByRole('button', { name: 'Envoyer le lien' }).click();
	await expect(page).toHaveTitle(link);
	await page.getByRole('button', { name: 'Copier le lien' }).click();
	await expect(page.getByText('Lien copié')).toBeVisible();
	expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(link);

	// Without https, and in a browser that copies nothing: the sentence comes again, so
	// it is read again.
	await page.evaluate(() => {
		Object.defineProperty(navigator, 'clipboard', { value: undefined });
		document.execCommand = () => false;
	});
	await page.getByRole('button', { name: 'Copier le lien' }).click();
	const problem = page.getByRole('alert').getByText('Votre navigateur ne copie pas');
	await problem.evaluate((sentence) => (sentence.dataset.old = 'yes'));
	await page.getByRole('button', { name: 'Copier le lien' }).click();
	await expect(problem).not.toHaveAttribute('data-old');
});

test('a link that was used', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	const code = await invite(page, { name: 'Jeanne' });
	await call(visitor, 'POST', '/invitation', { code, name: 'Jeanne', password });
	await visitor.context().clearCookies();
	await visitor.goto(linkOf(code));
	await expect(visitor.getByRole('heading', { name: 'Ce lien ne marche plus' })).toBeVisible();
	await visitor.getByRole('link', { name: 'J’ai déjà un compte' }).click();
	await expect(visitor).toHaveURL('/sign-in');
});

test('a link that is used while the page is open', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	const code = await invite(page, { name: 'Jeanne' });
	await visitor.goto(linkOf(code));
	await visitor.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await call(page, 'POST', '/invitation', { code, name: 'Jeanne', password });
	await visitor.getByLabel('Mot de passe').fill(password);
	await visitor.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(visitor.getByRole('heading', { name: 'Ce lien ne marche plus' })).toBeVisible();
});

test('somebody who lost their way in comes back with a passkey', async ({
	page,
	chapiton,
	visitor
}) => {
	await setUp(page, chapiton);
	await addJeanne(page, visitor);
	await visitor.context().clearCookies();

	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await expect(page.getByText(/ses anciennes clés d’accès/)).toBeVisible();
	await page.getByRole('button', { name: 'Créer un nouveau lien' }).click();
	const link = await linkOn(page);

	await addAuthenticator(visitor);
	await visitor.goto(link);
	await expect(visitor.getByRole('heading', { name: 'Bon retour, Jeanne' })).toBeVisible();
	await expect(visitor.getByText(/Vos anciennes clés d’accès/)).toBeVisible();
	await expect(visitor.getByLabel('Votre nom')).toBeHidden();
	await visitor.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('closed first, and only then removed', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await addJeanne(page, visitor);

	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await expect(page.getByRole('button', { name: 'Supprimer le compte' })).toBeHidden();
	await page.getByRole('button', { name: 'Fermer le compte' }).click();
	await expect(page.getByRole('heading', { name: 'Compte fermé' })).toBeVisible();
	await visitor.goto('/');
	await expect(visitor).toHaveURL('/sign-in');

	await page.getByRole('button', { name: 'Rouvrir le compte' }).click();
	await page.getByRole('button', { name: 'Fermer le compte' }).click();
	await page.getByRole('button', { name: 'Supprimer le compte' }).click();
	await expect(page.getByRole('dialog')).toContainText('ses signets et ses listes seront perdus');
	await page.getByRole('button', { name: 'Annuler' }).click();
	await page.getByRole('button', { name: 'Supprimer le compte' }).click();
	await page.getByRole('button', { name: 'Supprimer pour toujours' }).click();
	await expect(page).toHaveURL('/settings/people');
	await expect(page.getByRole('link', { name: /Jeanne/ })).toBeHidden();
});

test('an invitation that is cancelled, and what a new password ends', async ({
	page,
	chapiton,
	visitor
}) => {
	await setUp(page, chapiton);
	const code = await invite(page, { name: 'Marcel' });
	await page.goto('/account');
	await page.getByRole('button', { name: 'Changer' }).click();
	await expect(page.getByText('Les invitations que vous avez envoyées')).toBeVisible();
	await expect(page.getByText('Vos autres appareils devront se connecter')).toBeHidden();

	await page.goto('/settings/people');
	await page.getByRole('button', { name: 'Annuler Marcel' }).click();
	await expect(page.getByRole('heading', { name: 'Invitations' })).toBeHidden();
	await visitor.goto(linkOf(code));
	await expect(visitor.getByRole('heading', { name: 'Ce lien ne marche plus' })).toBeVisible();
});

test('a link that is opened while somebody is signed in', async ({ page, chapiton }) => {
	await setUp(page, chapiton);
	await page.goto(linkOf(await invite(page, { name: 'Jeanne' })));
	await expect(page.getByText('Cet appareil est connecté au compte de Zoé.')).toBeVisible();
	await page.getByRole('link', { name: 'Aller à l’accueil' }).click();
	await expect(page.getByRole('button', { name: 'Zoé' })).toBeVisible();

	// Going on is possible too, and is what the page said.
	await page.goBack();
	await page.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await page.getByLabel('Mot de passe').fill(password);
	await page.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(page.getByRole('button', { name: 'Jeanne' })).toBeVisible();
});

test('an invitation whose answer was lost', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await visitor.goto(linkOf(await invite(page, { name: 'Jeanne' })));
	await visitor.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await visitor.getByLabel('Mot de passe').fill(password);
	const create = visitor.getByRole('button', { name: 'Créer mon compte' });
	// It is done, but nobody hears of it.
	await visitor.route(
		'**/api/v1/invitation',
		async (route) => {
			await call(page, 'POST', '/invitation', route.request().postDataJSON());
			await route.abort();
		},
		{ times: 1 }
	);
	await create.click();
	await expect(visitor.getByText('C’est peut-être fait quand même')).toBeVisible();
	await create.click();
	await expect(visitor.getByRole('heading', { name: 'Ce lien ne marche plus' })).toBeVisible();
	await expect(visitor.getByText('votre compte existe déjà')).toBeVisible();
	await visitor.getByRole('link', { name: 'J’ai déjà un compte' }).click();
	await visitor.getByLabel('Votre nom').fill('Jeanne');
	await visitor.getByLabel('Mot de passe', { exact: true }).fill(password);
	await visitor.getByRole('button', { name: 'Se connecter' }).click();
	await expect(visitor.getByRole('button', { name: 'Jeanne' })).toBeVisible();
});

test('what was typed is still there in a page that the browser kept', async ({
	page,
	chapiton,
	visitor
}) => {
	await setUp(page, chapiton);
	await visitor.goto(linkOf(await invite(page, { name: 'Jeanne' })));
	const name = visitor.getByLabel('Votre nom');
	await name.fill('Jeanne Martin');
	await visitor.evaluate(async () => {
		dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
		// Longer than what the page would ask.
		await fetch('/api/v1/setup').then((answer) => answer.text());
		await new Promise((done) => setTimeout(done, 300));
	});
	await expect(name).toHaveValue('Jeanne Martin');
});

test('a new way in for the account that is open here', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await addJeanne(page, visitor);
	const code = await invite(page, { user: 2 });
	await visitor.goto(linkOf(code));
	await expect(visitor.getByRole('heading', { name: 'Bon retour, Jeanne' })).toBeVisible();
	await expect(visitor.getByText('Cet appareil est connecté')).toBeHidden();
	// Zoé leaves her account by opening it.
	await page.goto(linkOf(code));
	await expect(page.getByText('Cet appareil est connecté au compte de Zoé.')).toBeVisible();
});

test('too many invitations', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await addJeanne(page, visitor);
	for (let waiting = 0; waiting < 200; waiting++) await invite(page, { name: 'Marcel' });
	const full = page.getByText('Il y a déjà 200 invitations en attente');
	await page.goto('/settings/people');
	await page.getByRole('button', { name: 'Inviter quelqu’un' }).click();
	await page.getByLabel('Son nom').fill('Marcel');
	await page.getByRole('button', { name: 'Créer le lien' }).click();
	await expect(full).toBeVisible();

	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await page.getByRole('button', { name: 'Créer un nouveau lien' }).click();
	await expect(full).toBeVisible();
});
