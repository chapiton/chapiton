import type { Page } from '@playwright/test';
import { addAuthenticator, call, expect, goBack, password, setUp, test } from './chapiton.ts';

test.beforeEach(({ chapiton }) => {
	test.skip(!chapiton.knowsPasskeys, 'this server does not know the passkeys');
});

/** The server only asks for a proof after ten minutes, and never to read. */
async function refuseOnce(page: Page, path: string) {
	let refused = false;
	await page.route(`**/api/v1${path}`, (route) => {
		if (refused || route.request().method() === 'GET') return route.fallback();
		refused = true;
		const json = { error: 'prove first that it is you', reason: 'proof' };
		return route.fulfill({ status: 403, json });
	});
}

const signOut = async (page: Page, name: string) => {
	await page.getByRole('button', { name }).click();
	await page.getByRole('button', { name: 'Se déconnecter' }).click();
	// Until then, the header still has a button with this name.
	await expect(page).toHaveURL('/sign-in');
};

test('a first account with a passkey, then back in by touching a name', async ({
	page,
	chapiton
}) => {
	const device = await addAuthenticator(page);
	await page.goto('/setup');
	await page.getByLabel('Code du journal').fill(chapiton.code);
	await page.getByRole('button', { name: 'Continuer' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');

	// Closing the window of the system is not an error.
	await device.refuse(true);
	const create = page.getByRole('button', { name: 'Créer une clé d’accès' });
	await create.click();
	await expect(create).toHaveAttribute('aria-disabled', 'false');
	await expect(page.getByRole('alert').filter({ hasText: /./ })).toHaveCount(0);
	await device.refuse(false);
	await create.click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	expect(await device.count()).toBe(1);

	await signOut(page, 'Zoé');
	await expect(page.getByText('Votre clé d’accès fait le reste')).toBeVisible();
	await page.getByRole('button', { name: 'Zoé' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();

	// The same without knowing who it is.
	await signOut(page, 'Zoé');
	await page.getByRole('button', { name: 'Quelqu’un d’autre' }).click();
	await page.getByRole('button', { name: 'Utiliser ma clé d’accès' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('a passkey is offered once after a password', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await addAuthenticator(visitor);
	const signIn = async () => {
		await visitor.getByLabel('Votre nom').fill('Zoé');
		await visitor.getByLabel('Mot de passe', { exact: true }).fill(password);
		await visitor.getByRole('button', { name: 'Se connecter' }).click();
	};
	await visitor.goto('/display');
	await signIn();
	await expect(visitor.getByRole('heading', { name: /^La prochaine fois/ })).toBeVisible();
	await visitor.getByRole('button', { name: 'Plus tard' }).click();
	await expect(visitor).toHaveURL('/display');

	await visitor.goto('/');
	await signOut(visitor, 'Zoé');
	await visitor.getByRole('button', { name: 'Zoé' }).click();
	await signIn();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('the offer makes a passkey', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	const device = await addAuthenticator(visitor);
	await visitor.goto('/sign-in');
	await visitor.getByLabel('Votre nom').fill('Zoé');
	await visitor.getByLabel('Mot de passe', { exact: true }).fill(password);
	await visitor.getByRole('button', { name: 'Se connecter' }).click();
	await visitor.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	expect(await device.count()).toBe(1);
});

test('the offer, long after the sign-in', async ({ page, chapiton }) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/passkey');
	await refuseOnce(page, '/me/passkeys');
	await page.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	const proof = page.getByRole('dialog', { name: 'C’est bien vous ?' });
	await proof.getByLabel('Mot de passe').fill(password);
	await proof.getByRole('button', { name: 'Continuer' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	expect(await call(page, 'GET', '/me/passkeys')).toHaveLength(1);
});

test('each name opens its own account', async ({ page, chapiton }) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	const { code } = await call<{ code: string }>(page, 'POST', '/invitations', { name: 'Jeanne' });
	await page.goto('/account');
	await page.getByRole('button', { name: 'Ajouter une clé d’accès' }).click();
	await expect(page.getByRole('button', { name: /^Retirer/ })).toBeVisible();
	await page.goto(`/invitation#${code}`);
	await page.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(page.getByRole('button', { name: 'Jeanne' })).toBeVisible();
	await signOut(page, 'Jeanne');
	for (const name of ['Zoé', 'Jeanne']) {
		await page.getByRole('button', { name }).click();
		await expect(page).toHaveURL('/');
		await signOut(page, name);
	}
});

test('a passkey that was removed leads to the password', async ({ page, chapiton }) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/account');
	await page.getByRole('button', { name: 'Ajouter une clé d’accès' }).click();
	const remove = page.getByRole('button', { name: /^Retirer/ });
	await remove.click();
	await page.getByRole('button', { name: 'Retirer la clé' }).click();
	await expect(remove).toBeHidden();

	await page.goto('/');
	await signOut(page, 'Zoé');
	await page.getByRole('button', { name: 'Zoé' }).click();
	await expect(page.getByText('Chapiton ne connaît pas cette clé d’accès')).toBeVisible();
	await expect(page.getByLabel('Votre nom')).toHaveValue('Zoé');
	await page.goBack();
	await page.getByRole('button', { name: 'Zoé' }).click();
	await expect(page.getByLabel('Votre nom')).toHaveValue('Zoé');
	await expect(page.getByText('Chapiton ne connaît pas cette clé d’accès')).toBeHidden();
});

test('a proof that is too old, then what was asked', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/account');
	await refuseOnce(page, '/me/passkeys');
	await page.getByRole('button', { name: 'Ajouter une clé d’accès' }).click();
	const proof = page.getByRole('dialog', { name: 'C’est bien vous ?' });
	await proof.getByLabel('Mot de passe').fill('pas celui-là');
	await proof.getByRole('button', { name: 'Continuer' }).click();
	await expect(proof.getByLabel('Mot de passe')).toHaveAccessibleDescription(
		/Ce n’est pas votre mot de passe/
	);
	await proof.getByLabel('Mot de passe').fill(password);
	await proof.getByRole('button', { name: 'Continuer' }).click();
	await expect(proof).toBeHidden();
	await expect(page.getByRole('button', { name: /^Retirer/ })).toHaveCount(1);
	// The same passkey, not a second one.
	expect(await device.count()).toBe(1);
});

test('nothing goes on for whoever leaves without a proof', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	const { code } = await call<{ code: string }>(page, 'POST', '/invitations', { name: '' });
	await call(visitor, 'POST', '/invitation', { code, name: 'Jeanne', password });
	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await refuseOnce(page, '/invitations');
	const ask = page.getByRole('button', { name: 'Créer un nouveau lien' });
	await ask.click();
	const proof = page.getByRole('dialog', { name: 'C’est bien vous ?' });
	await expect(proof).toBeVisible();
	await goBack(page);
	await expect(page.getByRole('heading', { name: 'Personnes' })).toBeVisible();
	await expect(proof).toBeHidden();

	// Without a keyboard nor a way back, there is a button.
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await refuseOnce(page, '/invitations');
	await ask.click();
	await proof.getByRole('button', { name: 'Annuler' }).click();
	await expect(proof).toBeHidden();
	await expect(ask).toBeFocused();
	expect(await call(page, 'GET', '/invitations')).toEqual([]);
});

test('giving no proof keeps what was typed', async ({ page, chapiton }) => {
	await addAuthenticator(page);
	await page.goto('/setup');
	await page.getByLabel('Code du journal').fill(chapiton.code);
	await page.getByRole('button', { name: 'Continuer' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');
	await page.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();

	await page.goto('/account');
	await page.getByRole('button', { name: /^Retirer/ }).click();
	await page.getByRole('button', { name: 'Retirer la clé' }).click();
	await expect(page.getByText('C’est votre seul moyen d’entrer')).toBeVisible();

	await refuseOnce(page, '/me/password');
	await page.getByRole('button', { name: 'Choisir' }).click();
	const field = page.getByLabel('Nouveau mot de passe');
	await field.fill(password);
	await page.getByRole('button', { name: 'Enregistrer' }).click();
	const proof = page.getByRole('dialog', { name: 'C’est bien vous ?' });
	await expect(proof).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(proof).toBeHidden();
	await expect(field).toHaveValue(password);

	await refuseOnce(page, '/me/password');
	await page.getByRole('button', { name: 'Enregistrer' }).click();
	await proof.getByRole('button', { name: 'Utiliser ma clé d’accès' }).click();
	await expect(page.getByText('Défini')).toBeVisible();
});

test('an administrator proves who they are before a new way in for somebody', async ({
	page,
	chapiton,
	visitor
}) => {
	await setUp(page, chapiton);
	const { code } = await call<{ code: string }>(page, 'POST', '/invitations', { name: '' });
	await call(visitor, 'POST', '/invitation', { code, name: 'Jeanne', password });
	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await refuseOnce(page, '/invitations');
	await page.getByRole('button', { name: 'Créer un nouveau lien' }).click();
	const proof = page.getByRole('dialog', { name: 'C’est bien vous ?' });
	await proof.getByLabel('Mot de passe').fill(password);
	await proof.getByRole('button', { name: 'Continuer' }).click();
	await expect(page.getByText(/\/invitation#.+/)).toBeVisible();
});
