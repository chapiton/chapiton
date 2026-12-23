import type { Page } from '@playwright/test';
import {
	addAuthenticator,
	addJeanne,
	addPasskey,
	call,
	expect,
	goBack,
	invite,
	password,
	prove,
	sayProof,
	setUp,
	test
} from './chapiton.ts';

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

/** What the server says of a passkey that came too late. */
const refuse = (page: Page, path: string, times?: number) =>
	page.route(
		`**/api/v1${path}`,
		(route) => {
			if (route.request().method() === 'GET') return route.fallback();
			return route.fulfill({ status: 400, json: { error: 'this passkey came too late' } });
		},
		{ times }
	);

const proofOf = (page: Page) => page.getByRole('dialog', { name: 'C’est bien vous ?' });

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
	expect(await device.names()).toEqual(['Zoé']);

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
	await sayProof(visitor, 10);
	await visitor.goto('/sign-in');
	await visitor.getByLabel('Votre nom').fill('Zoé');
	await visitor.getByLabel('Mot de passe', { exact: true }).fill(password);
	await visitor.getByRole('button', { name: 'Se connecter' }).click();
	await visitor.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	expect(await device.names()).toEqual(['Zoé']);
});

test('long after the sign-in, the proof comes before the passkey', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await setUp(page, chapiton);
	await sayProof(page, 0);
	await page.goto('/passkey');
	await expect(page.getByText(/seulement à cette adresse.+localhost:\d+\./)).toBeVisible();
	const create = page.getByRole('button', { name: 'Créer une clé d’accès' });
	await create.click();
	await expect(proofOf(page)).toBeVisible();
	expect(await device.names()).toEqual([]);
	await proofOf(page).getByRole('button', { name: 'Annuler' }).click();
	await expect(create).toHaveAttribute('aria-disabled', 'false');
	expect(await device.names()).toEqual([]);

	await create.click();
	await prove(page);
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	expect(await device.names()).toEqual(['Zoé']);
	expect(await call(page, 'GET', '/me/passkeys')).toHaveLength(1);

	// Not twice in a row, but again when it may end before the passkey is made.
	await page.goto('/account');
	const add = page.getByRole('button', { name: 'Ajouter une clé d’accès' });
	await add.click();
	await expect(page.getByText('Cet appareil a déjà une clé d’accès pour vous')).toBeVisible();
	await expect(proofOf(page)).toBeHidden();
	await sayProof(page, 4);
	await add.click();
	await expect(proofOf(page)).toBeVisible();
});

test('a server that does not say whether it needs a proof', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/account');
	const add = page.getByRole('button', { name: 'Ajouter une clé d’accès' });
	const answers = [{ status: 405 }, { status: 404, json: { error: 'not found' } }];
	for (const answer of answers) {
		await page.route('**/api/v1/me/proof', (route) =>
			route.request().method() === 'GET' ? route.fulfill(answer) : route.fallback()
		);
		await add.click();
		await expect(proofOf(page)).toBeVisible();
		expect(await device.names()).toEqual([]);
		await proofOf(page).getByRole('button', { name: 'Annuler' }).click();
	}
	await add.click();
	await prove(page);
	await expect(page.getByRole('button', { name: /^Retirer/ })).toBeVisible();

	// A silence is not an answer.
	await page.route('**/api/v1/me/proof', (route) => route.abort());
	await add.click();
	await expect(page.getByText('Chapiton ne répond pas')).toBeVisible();
	await expect(proofOf(page)).toBeHidden();
});

test('a server that has enough passkeys, or this one already', async ({
	page,
	chapiton,
	visitor
}) => {
	const device = await addAuthenticator(page);
	await setUp(page, chapiton);
	await sayProof(page, 10);
	await page.goto('/account');
	const add = page.getByRole('button', { name: 'Ajouter une clé d’accès' });
	const known = page.getByText('Cette clé d’accès ouvre déjà un compte');
	await expect(add).toBeVisible();
	await page.route(
		'**/api/v1/me/passkeys',
		(route) => route.fulfill({ status: 409, json: { error: 'full', reason: 'too_many' } }),
		{ times: 1 }
	);
	await add.click();
	await expect(page.getByText('Vous avez déjà 20 clés d’accès')).toBeVisible();
	await expect(page.getByText('vous pouvez l’y supprimer')).toBeVisible();
	await expect.poll(device.names).toEqual([]);

	// The server gets it twice, and says so itself. It opens the account: it stays.
	await page.route(
		'**/api/v1/me/passkeys',
		async (route) => {
			await page.evaluate(
				(body) =>
					fetch('/api/v1/me/passkeys', {
						method: 'POST',
						headers: { 'content-type': 'application/json' },
						body
					}).then((answer) => answer.text()),
				route.request().postData()
			);
			await route.continue();
		},
		{ times: 1 }
	);
	await add.click();
	await expect(known).toBeVisible();
	await expect(page.getByText('vous pouvez l’y supprimer')).toBeHidden();
	expect(await device.names()).toEqual(['Zoé']);

	// This is not a name that is taken.
	const hers = await addAuthenticator(visitor);
	await visitor.goto(`/invitation#${await invite(page, { name: 'Jeanne' })}`);
	await visitor.route('**/api/v1/invitation', (route) =>
		route.fulfill({ status: 409, json: { error: 'already here', reason: 'known' } })
	);
	await visitor.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(visitor.getByText('Cette clé d’accès ouvre déjà un compte')).toBeVisible();
	await expect(visitor.getByText('Quelqu’un porte déjà ce nom')).toBeHidden();
	expect(await hers.names()).toEqual(['Jeanne']);
});

test('each name opens its own account', async ({ page, chapiton }) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	const code = await invite(page, { name: 'Jeanne' });
	await page.goto('/account');
	await addPasskey(page);
	await page.goto(`/invitation#${code}`);
	await page.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(page.getByRole('button', { name: 'Jeanne' })).toBeVisible();
	await signOut(page, 'Jeanne');
	for (const name of ['Zoé', 'Jeanne']) {
		await page.getByRole('button', { name }).click();
		await expect(page).toHaveURL('/');
		// Nor does the device offer the passkey of the other one for a proof.
		await page.goto('/account');
		await sayProof(page, 0);
		await page.getByRole('button', { name: 'Ajouter une clé d’accès' }).click();
		await proofOf(page).getByRole('button', { name: 'Utiliser ma clé d’accès' }).click();
		await expect(page.getByText('Cet appareil a déjà une clé d’accès pour vous')).toBeVisible();
		await page.goto('/');
		await signOut(page, name);
	}
});

test('a passkey that was removed leads to the password', async ({ page, chapiton }) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/account');
	await addPasskey(page);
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

test('a proof that the server asks for all the same', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await setUp(page, chapiton);
	await sayProof(page, 0);
	await page.goto('/account');
	await refuseOnce(page, '/me/passkeys');
	const add = page.getByRole('button', { name: 'Ajouter une clé d’accès' });
	await add.click();
	const field = proofOf(page).getByLabel('Mot de passe');
	await field.fill('pas celui-là');
	await proofOf(page).getByRole('button', { name: 'Continuer' }).click();
	await expect(field).toHaveAccessibleDescription(/Ce n’est pas votre mot de passe/);
	await prove(page);

	// The passkey is made, and opens nothing for whoever closes this one.
	await expect(field).toHaveValue('');
	await proofOf(page).getByRole('button', { name: 'Annuler' }).click();
	await expect(page.getByText('vous pouvez l’y supprimer')).toBeVisible();
	await expect.poll(device.names).toEqual([]);

	await refuseOnce(page, '/me/passkeys');
	await add.click();
	await prove(page);
	await expect(page.getByRole('button', { name: /^Retirer/ })).toHaveCount(1);
	// The same passkey, not a second one.
	expect(await device.names()).toEqual(['Zoé']);
});

test('one proof is enough for two actions', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await call(visitor, 'POST', '/session', { name: 'Zoé', password });
	await page.goto('/account');
	// The server only refuses once both have been sent.
	const waiting: (() => void)[] = [];
	const done: string[] = [];
	await page.route(/\/api\/v1\/(session|me\/sessions\/\d+)$/, async (route) => {
		const { pathname } = new URL(route.request().url());
		if (done.length + waiting.length >= 2 && !waiting.length) {
			done.push(pathname);
			return route.fulfill({ status: 204 });
		}
		await new Promise<void>((go) => {
			waiting.push(go);
			if (waiting.length === 2) for (const go of waiting) go();
		});
		done.push(pathname);
		if (done.length === 2) waiting.length = 0;
		await route.fulfill({ status: 403, json: { error: 'prove it', reason: 'proof' } });
	});
	await page.getByRole('button', { name: /^Déconnecter/ }).click();
	await page.getByRole('button', { name: 'Zoé' }).click();
	await page.getByRole('button', { name: 'Se déconnecter' }).click();
	await prove(page);
	await expect.poll(() => done.length).toBe(4);
	expect(done.slice(2).sort()).toEqual(done.slice(0, 2).sort());
	await expect(proofOf(page)).toBeHidden();
});

test('no proof is asked on the page that comes next', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await addJeanne(page, visitor);
	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	let answer = () => {};
	const asked = new Promise<void>((resolve) => {
		page.route('**/api/v1/invitations', async (route) => {
			if (route.request().method() === 'GET') return route.fallback();
			await new Promise<void>((go) => {
				answer = go;
				resolve();
			});
			await route.fulfill({ status: 403, json: { error: 'prove it', reason: 'proof' } });
		});
	});
	await page.getByRole('button', { name: 'Créer un nouveau lien' }).click();
	await asked;
	await goBack(page);
	await expect(page.getByRole('heading', { name: 'Personnes' })).toBeVisible();
	const refused = page.waitForResponse((response) => response.status() === 403);
	answer();
	await (await refused).finished();
	// The dialog would first ask for the passkeys, then come.
	await page.evaluate(() => fetch('/api/v1/me/passkeys').then((answer) => answer.text()));
	await expect(proofOf(page)).toBeHidden();
	await expect(page.getByRole('alert').filter({ hasText: /./ })).toHaveCount(0);
});

test('a proof without a passkey for this address', async ({ page, chapiton }) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	await sayProof(page, 0);
	await page.goto('/account');
	const ask = page.getByRole('button', { name: 'Ajouter une clé d’accès' });
	const byPasskey = proofOf(page).getByRole('button', { name: 'Utiliser ma clé d’accès' });
	await ask.click();
	await expect(proofOf(page).getByLabel('Mot de passe')).toBeVisible();
	await expect(byPasskey).toBeHidden();

	// One that works elsewhere, and no password.
	const elsewhere = {
		id: 1,
		name: 'Mac',
		origin: 'https://livres.example.org',
		created_at: Date.now(),
		last_used_at: Date.now()
	};
	await page.route('**/api/v1/me/passkeys', (route) => route.fulfill({ json: [elsewhere] }));
	await page.route('**/api/v1/me', (route) =>
		route.fulfill({ json: { id: 1, name: 'Zoé', role: 'admin', has_password: false } })
	);
	await page.reload();
	await expect(
		page.getByText('Marche seulement à l’adresse https://livres.example.org')
	).toBeVisible();
	await ask.click();
	await expect(proofOf(page)).toContainText('elle ne marche pas à cette adresse');
	await expect(byPasskey).toBeHidden();
});

test('a passkey of this device for another port of the same host', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/account');
	await addPasskey(page);
	const add = page.getByRole('button', { name: 'Ajouter une clé d’accès' });
	await add.click();
	await expect(page.getByText('Cet appareil a déjà une clé d’accès pour vous')).toBeVisible();

	// The same one, made at two other addresses as far as the server knows.
	const [here] = await call<{ origin: string }[]>(page, 'GET', '/me/passkeys');
	const made = ['http://localhost:1', 'https://livres.example.org'];
	await page.route('**/api/v1/me/passkeys', (route) =>
		route.fulfill({ json: made.map((origin, id) => ({ ...here, id, origin })) })
	);
	await add.click();
	const sentence = page.getByRole('alert').filter({ hasText: 'pour une autre adresse' });
	// Only the one that the device could have taken for this one.
	await expect(sentence).toContainText('http://localhost:1. Entrez à cette adresse');
	await expect(page.getByText('Il n’y a rien à faire')).toBeHidden();
	expect(await device.names()).toEqual(['Zoé']);
});

test('a name that is taken leaves no passkey behind', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	const device = await addAuthenticator(visitor);
	await visitor.goto(`/invitation#${await invite(page, { name: 'Zoé' })}`);
	await expect(visitor.getByText(/seulement à cette adresse.+localhost:\d+\./)).toBeVisible();
	const name = visitor.getByLabel('Votre nom');
	const create = visitor.getByRole('button', { name: 'Créer une clé d’accès' });
	await create.click();
	await expect(name).toHaveAccessibleDescription(/Quelqu’un porte déjà ce nom/);
	await expect(name).toBeFocused();
	await name.fill('Jeanne');
	// The system asks nothing the second time.
	await device.refuse(true);
	await create.click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await expect.poll(device.names).toEqual(['Jeanne']);

	await device.refuse(false);
	await signOut(visitor, 'Jeanne');
	await visitor.getByRole('button', { name: 'Jeanne' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('whoever leaves after a name that is taken leaves no passkey', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/account');
	await addPasskey(page);
	await page.goto(`/invitation#${await invite(page, { name: 'zoé' })}`);
	await page.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(page.getByText(/Quelqu’un porte déjà ce nom/)).toBeVisible();
	expect((await device.names()).sort()).toEqual(['Zoé', 'zoé'].sort());
	await page.getByRole('link', { name: 'Aller à l’accueil' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await expect(page.getByText('vous pouvez l’y supprimer')).toBeVisible();
	// The one that opens the account is not touched.
	await expect.poll(device.names).toEqual(['Zoé']);
});

test('a passkey that became too old while they looked for a name', async ({
	page,
	chapiton,
	visitor
}) => {
	await setUp(page, chapiton);
	const device = await addAuthenticator(visitor);
	await visitor.goto(`/invitation#${await invite(page, { name: 'Zoé' })}`);
	const create = visitor.getByRole('button', { name: 'Créer une clé d’accès' });
	await create.click();
	await expect(visitor.getByText(/Quelqu’un porte déjà ce nom/)).toBeVisible();
	await refuse(visitor, '/invitation', 1);
	await visitor.getByLabel('Votre nom').fill('Jeanne');
	await create.click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await expect.poll(device.names).toEqual(['Jeanne']);
});

test('a password after all, when the passkey is already made', async ({
	page,
	chapiton,
	visitor
}) => {
	await setUp(page, chapiton);
	const device = await addAuthenticator(visitor);
	await visitor.goto(`/invitation#${await invite(page, { name: 'Zoé' })}`);
	await visitor.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(visitor.getByText(/Quelqu’un porte déjà ce nom/)).toBeVisible();
	await visitor.getByLabel('Votre nom').fill('Jeanne');
	await visitor.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await visitor.getByLabel('Mot de passe').fill(password);
	await visitor.getByRole('button', { name: 'Créer mon compte' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await expect(visitor.getByText('vous pouvez l’y supprimer')).toBeVisible();
	await expect.poll(device.names).toEqual([]);
});

test('a passkey that the server refuses does not stay', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await page.goto('/setup');
	const code = page.getByLabel('Code du journal');
	await code.fill(chapiton.code);
	await page.getByRole('button', { name: 'Continuer' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');
	const create = page.getByRole('button', { name: 'Créer une clé d’accès' });
	const left = page.getByText('vous pouvez l’y supprimer');

	await refuse(page, '/setup', 1);
	await create.click();
	await expect(left).toBeVisible();
	await expect.poll(device.names).toEqual([]);

	// The server was started again: the code is another one.
	await chapiton.restart();
	await create.click();
	await expect(code).toHaveAccessibleDescription(/Ce n’est pas le bon code/);
	await expect(left).toBeVisible();
	await expect.poll(device.names).toEqual([]);

	await code.fill(chapiton.code);
	await code.press('Enter');
	await create.click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();

	// The same in the page of the account.
	await sayProof(page, 10);
	await refuse(page, '/me/passkeys');
	await call(page, 'POST', '/me/password', { new: password });
	await page.goto('/account');
	await page.getByRole('button', { name: /^Retirer/ }).click();
	await page.getByRole('button', { name: 'Retirer la clé' }).click();
	await expect(page.getByText('Vous n’en avez pas encore')).toBeVisible();
	await page.getByRole('button', { name: 'Ajouter une clé d’accès' }).click();
	await expect(left).toBeVisible();
	// The one that was removed by hand is not ours to take off.
	await expect.poll(device.names).toHaveLength(1);
});

test('without an answer, the passkey stays and is sent again', async ({ page, chapiton }) => {
	const device = await addAuthenticator(page);
	await page.goto('/setup');
	await page.getByLabel('Code du journal').fill(chapiton.code);
	await page.getByRole('button', { name: 'Continuer' }).click();
	await page.getByLabel('Votre nom').fill('Zoé');
	// It was done, but the answer is lost.
	await page.route(
		'**/api/v1/setup',
		async (route) => {
			await route.fetch();
			await route.abort();
		},
		{ times: 1 }
	);
	const create = page.getByRole('button', { name: 'Créer une clé d’accès' });
	await create.click();
	await expect(page.getByText('C’est peut-être fait quand même')).toBeVisible();
	await page.context().clearCookies();
	await create.click();
	await expect(page.getByText('Ce serveur a déjà un compte')).toBeVisible();
	await expect(page.getByText('vous pouvez l’y supprimer')).toBeHidden();
	expect(await device.names()).toEqual(['Zoé']);
	await page.getByRole('button', { name: 'Utiliser ma clé d’accès' }).click();
	await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
});

test('a link that is used while the passkey is made', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	const code = await invite(page, { name: 'Jeanne' });
	const device = await addAuthenticator(visitor);
	await visitor.goto(`/invitation#${code}`);
	const create = visitor.getByRole('button', { name: 'Créer une clé d’accès' });
	await expect(create).toBeVisible();
	await call(page, 'POST', '/invitation', { code, name: 'Jeanne', password });
	await create.click();
	await expect(visitor.getByRole('heading', { name: 'Ce lien ne marche plus' })).toBeVisible();
	await expect(visitor.getByText('vous pouvez l’y supprimer')).toBeVisible();
	await expect.poll(device.names).toEqual([]);
});

test('whoever has a single passkey prepares a second way in', async ({
	page,
	chapiton,
	visitor
}) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	await addAuthenticator(visitor);
	await visitor.goto(`/invitation#${await invite(page, { name: 'Jeanne' })}`);
	await visitor.getByRole('button', { name: 'Créer une clé d’accès' }).click();
	await expect(visitor.getByRole('heading', { name: 'Accueil' })).toBeVisible();
	await visitor.goto('/account');
	const offer = visitor.getByRole('heading', { name: 'Prévoyez un deuxième moyen d’entrer' });
	await expect(offer).toBeVisible();
	await expect(visitor.getByText('il faudra demander un nouveau lien')).toBeVisible();
	await visitor.getByRole('button', { name: 'Choisir un mot de passe' }).click();
	await visitor.getByLabel('Nouveau mot de passe').fill(password);
	await visitor.getByRole('button', { name: 'Enregistrer' }).click();
	await expect(visitor.getByText('Défini')).toBeVisible();
	await expect(offer).toBeHidden();

	// Zoé has a password. Without it, nobody could help her.
	await page.goto('/account');
	await addPasskey(page);
	const alone = page.getByText('personne ne pourra vous envoyer un nouveau lien');
	await expect(alone).toBeHidden();
	await page.route('**/api/v1/me', (route) =>
		route.fulfill({ json: { id: 1, name: 'Zoé', role: 'admin', has_password: false } })
	);
	await page.reload();
	await expect(alone).toBeVisible();

	// Another administrator could, unless their account is closed.
	const { id } = await call<{ id: number }>(visitor, 'GET', '/me');
	await call(page, 'PATCH', `/users/${id}`, { role: 'admin' });
	await page.reload();
	await expect(page.getByText('il faudra demander un nouveau lien')).toBeVisible();
	await call(page, 'PATCH', `/users/${id}`, { disabled: true });
	await page.reload();
	await expect(alone).toBeVisible();
});

test('after a passkey is removed, the devices that are still in', async ({
	page,
	chapiton,
	visitor
}) => {
	await addAuthenticator(page);
	await setUp(page, chapiton);
	await page.goto('/requests');
	await page.goto('/account');
	const removeOne = async () => {
		await page.getByRole('button', { name: /^Retirer/ }).click();
		await page.getByRole('button', { name: 'Retirer la clé' }).click();
		await expect(page.getByText('Vous n’en avez pas encore')).toBeVisible();
	};
	const devices = page.getByRole('link', { name: 'Voir mes appareils' });
	await addPasskey(page);
	await expect(devices).toBeHidden();
	await removeOne();
	// This one is the only one.
	await expect(devices).toBeHidden();

	await call(visitor, 'POST', '/session', { name: 'Zoé', password });
	await page.getByRole('button', { name: 'Ajouter une clé d’accès' }).click();
	await removeOne();
	await devices.click();
	await expect(page.getByRole('heading', { name: 'Appareils connectés' })).toBeInViewport();
	await expect(page.getByRole('heading', { name: 'Appareils connectés' })).toBeFocused();
	// This was a place in the page, not another one.
	await page.getByRole('button', { name: 'Retour' }).click();
	await expect(page.getByRole('heading', { name: 'Demandes' })).toBeVisible();
});

test('nothing goes on for whoever leaves without a proof', async ({ page, chapiton, visitor }) => {
	await setUp(page, chapiton);
	await addJeanne(page, visitor);
	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await refuseOnce(page, '/invitations');
	const ask = page.getByRole('button', { name: 'Créer un nouveau lien' });
	await ask.click();
	const proof = proofOf(page);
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
	await page.getByRole('button', { name: 'Choisir', exact: true }).click();
	const field = page.getByLabel('Nouveau mot de passe');
	await field.fill(password);
	await page.getByRole('button', { name: 'Enregistrer' }).click();
	const proof = proofOf(page);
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
	await addJeanne(page, visitor);
	await page.goto('/settings/people');
	await page.getByRole('link', { name: /Jeanne/ }).click();
	await refuseOnce(page, '/invitations');
	await page.getByRole('button', { name: 'Créer un nouveau lien' }).click();
	await prove(page);
	await expect(page.getByText(/\/invitation#.+/)).toBeVisible();
});
