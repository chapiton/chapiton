import AxeBuilder from '@axe-core/playwright';
import type { Page } from '@playwright/test';
import {
	addAuthenticator,
	addJeanne,
	addPasskey,
	call,
	expect,
	invite,
	password,
	sayProof,
	setUp,
	test,
	type Chapiton
} from './chapiton.ts';

/** Each screen: its picture in `test-results/pictures`, in both themes and on
 * both sizes, and what can be measured on it. */

interface Setting {
	page: Page;
	chapiton: Chapiton;
}

interface Screen {
	/** Leads there. */
	open: (setting: Setting) => Promise<unknown>;
}

const sizes = {
	phone: { width: 390, height: 844 },
	computer: { width: 1440, height: 900 }
};

const goTo =
	(path: string) =>
	async ({ page, chapiton }: Setting) => {
		await setUp(page, chapiton);
		await page.goto(path);
	};

const press = (page: Page, name: string | RegExp) => page.getByRole('button', { name }).click();

async function enterCode({ page, chapiton }: Setting) {
	await page.goto('/setup');
	await page.getByLabel('Code du journal').fill(chapiton.code);
	await press(page, 'Continuer');
	await page.getByLabel('Votre nom').fill('Zoé');
}

/** Zoé is signed in, Jeanne has an account. */
async function setUpWithJeanne({ page, chapiton }: Setting) {
	await setUp(page, chapiton);
	await addJeanne(page, page);
	await call(page, 'POST', '/session', { name: 'Zoé', password, device: 'Mac' });
}

async function openJeanne(setting: Setting) {
	await setUpWithJeanne(setting);
	await setting.page.goto('/settings/people/2');
}

async function openInvitation(setting: Setting, whom: { name: string } | { user: number }) {
	const { page } = setting;
	await setUpWithJeanne(setting);
	const code = await invite(page, whom);
	await page.context().clearCookies();
	await page.goto(`/invitation#${code}`);
}

/** Zoé also listens on her phone. Without the cookie of the page: coming in with it
 * would end the session that is there. */
async function openAccount(setting: Setting) {
	await setUpWithJeanne(setting);
	const body = JSON.stringify({ name: 'Zoé', password, device: 'iPhone' });
	const headers = { 'content-type': 'application/json' };
	await fetch(`${setting.chapiton.origin}/api/v1/session`, { method: 'POST', headers, body });
	await setting.page.goto('/account');
}

const screens: Record<string, Screen> = {
	'first-start-code': { open: ({ page }) => page.goto('/setup') },
	'first-start-wrong-code': {
		async open({ page }) {
			await page.goto('/setup');
			await page.getByLabel('Code du journal').fill('AAAA-AAAA');
			await press(page, 'Continuer');
			await expect(page.getByText('Ce n’est pas le bon code')).toBeVisible();
		}
	},
	'first-start-account': { open: enterCode },
	'first-start-password': {
		async open(setting) {
			await enterCode(setting);
			await press(setting.page, 'Choisir un mot de passe');
			await expect(setting.page.getByText('Pour le compte de Zoé.')).toBeVisible();
		}
	},
	'first-start-earlier-server': { open: ({ page }) => page.goto('/setup/earlier') },
	'sign-in-people': {
		async open({ page, chapiton }) {
			await goTo('/')({ page, chapiton });
			await press(page, /Zoé/);
			await press(page, 'Se déconnecter');
			await expect(page.getByRole('heading', { name: 'Qui écoute ?' })).toBeVisible();
		}
	},
	'sign-in-names': {
		async open(setting) {
			await screens['sign-in-people'].open(setting);
			await press(setting.page, 'Enlever un nom');
			await expect(setting.page.getByRole('button', { name: 'Terminé' })).toBeVisible();
		}
	},
	'sign-in': {
		async open({ page, chapiton }) {
			await setUp(page, chapiton);
			await page.context().clearCookies();
			await page.goto('/sign-in');
		}
	},
	'sign-in-wrong-password': {
		async open({ page, chapiton }) {
			await setUp(page, chapiton);
			await page.goto(`${chapiton.bareOrigin}/sign-in`);
			await page.getByLabel('Votre nom').fill('Zoé');
			await page.getByLabel('Mot de passe', { exact: true }).fill('chapitre');
			await press(page, 'Se connecter');
			await expect(page.getByText('ne vont pas ensemble')).toBeVisible();
		}
	},
	'sign-in-forgotten': { open: goTo('/sign-in/forgotten') },
	'sign-in-offer': { open: goTo('/passkey') },
	'invitation-new': {
		open: (setting) => openInvitation(setting, { name: 'Marcel' })
	},
	'invitation-known': { open: (setting) => openInvitation(setting, { user: 2 }) },
	'invitation-signed-in': {
		async open({ page, chapiton }) {
			await setUp(page, chapiton);
			await page.goto(`/invitation#${await invite(page, { name: 'Marcel' })}`);
		}
	},
	'invitation-dead': { open: ({ page }) => page.goto('/invitation#nothing') },
	home: { open: goTo('/') },
	menu: {
		async open(setting) {
			await goTo('/')(setting);
			await press(setting.page, /Zoé/);
		}
	},
	requests: { open: goTo('/requests') },
	search: { open: goTo('/search?q=mers') },
	display: { open: goTo('/display') },
	'display-large-and-contrasted': {
		async open(setting) {
			await goTo('/display')(setting);
			await setting.page.getByText('Très grande').locator('..').click();
			await setting.page.getByRole('switch', { name: 'Contraste renforcé' }).click();
		}
	},
	account: {
		async open(setting) {
			await addAuthenticator(setting.page);
			await openAccount(setting);
			await addPasskey(setting.page);
		}
	},
	'account-remove-passkey': {
		async open(setting) {
			await screens.account.open(setting);
			await press(setting.page, /^Retirer/);
		}
	},
	'account-second-way-in': {
		async open({ page, chapiton }) {
			await addAuthenticator(page);
			await enterCode({ page, chapiton });
			await press(page, 'Créer une clé d’accès');
			await expect(page.getByRole('heading', { name: 'Accueil' })).toBeVisible();
			await page.goto('/account');
			await expect(page.getByText('Prévoyez un deuxième moyen d’entrer')).toBeVisible();
		}
	},
	'account-passkey-removed': {
		async open(setting) {
			await screens['account-remove-passkey'].open(setting);
			await press(setting.page, 'Retirer la clé');
			await expect(setting.page.getByText('Voir mes appareils')).toBeVisible();
		}
	},
	'account-passkey-refused': {
		async open(setting) {
			const { page } = setting;
			await addAuthenticator(page);
			await openAccount(setting);
			await page.route('**/api/v1/me/passkeys', (route) =>
				route.request().method() === 'GET'
					? route.fallback()
					: route.fulfill({ status: 400, json: { error: 'too late' } })
			);
			await sayProof(page, 10);
			await press(page, 'Ajouter une clé d’accès');
			await expect(page.getByText('vous pouvez l’y supprimer')).toBeVisible();
		}
	},
	'account-password': {
		async open(setting) {
			await openAccount(setting);
			await call(setting.page, 'POST', '/invitations', { name: 'Marcel' });
			await setting.page.reload();
			await press(setting.page, 'Changer');
		}
	},
	'account-proof': {
		async open(setting) {
			await screens.account.open(setting);
			await setting.page.route('**/api/v1/me/sessions/*', (route) =>
				route.fulfill({ status: 403, json: { error: 'prove it', reason: 'proof' } })
			);
			await press(setting.page, /^Déconnecter/);
			await expect(setting.page.getByRole('dialog')).toBeVisible();
		}
	},
	settings: { open: goTo('/settings') },
	people: {
		async open(setting) {
			await setUpWithJeanne(setting);
			await call(setting.page, 'POST', '/invitations', { name: 'Marcel' });
			await call(setting.page, 'POST', '/invitations', { user: 2 });
			await setting.page.goto('/settings/people');
		}
	},
	'people-invite': {
		async open(setting) {
			await setUpWithJeanne(setting);
			await setting.page.goto('/settings/people');
			await press(setting.page, 'Inviter quelqu’un');
		}
	},
	person: { open: openJeanne },
	'person-new-link': {
		async open(setting) {
			await openJeanne(setting);
			await press(setting.page, 'Créer un nouveau lien');
			await expect(setting.page.getByText(/\/invitation#/)).toBeVisible();
		}
	},
	'person-closed': {
		async open(setting) {
			await openJeanne(setting);
			await press(setting.page, 'Fermer le compte');
			await expect(setting.page.getByRole('button', { name: 'Rouvrir le compte' })).toBeVisible();
		}
	},
	'person-remove': {
		async open(setting) {
			await screens['person-closed'].open(setting);
			await press(setting.page, 'Supprimer le compte');
		}
	},
	'not-found': { open: goTo('/nothing/here') },
	'not-found-inside': { open: goTo('/library/12') },
	'no-answer': {
		async open({ page }) {
			await page.route('**/api/**', (route) => route.abort());
			await page.goto('/');
		}
	}
};

/** Whatever is wider than the screen, or cut by what holds it. Nobody can scroll
 * to what begins before the screen, and nobody reads one letter per line. */
const lost = (page: Page) =>
	page.evaluate(() => {
		const isBefore = (element: Element) => {
			const { left, right } = element.getBoundingClientRect();
			return left < -1 && right > 1;
		};
		const isNarrow = (element: Element) => {
			const text = [...element.childNodes].find(({ nodeType }) => nodeType === Node.TEXT_NODE);
			if (!text || text.textContent!.trim().length < 4 || !element.checkVisibility()) return false;
			const { clipPath, fontSize } = getComputedStyle(element);
			const { width } = element.getBoundingClientRect();
			return clipPath === 'none' && element.tagName !== 'TITLE' && width < 2 * parseFloat(fontSize);
		};
		const isCut = (element: Element) => {
			const { overflowX, clipPath } = getComputedStyle(element);
			return (
				clipPath === 'none' &&
				overflowX !== 'visible' &&
				element.tagName !== 'INPUT' &&
				element.scrollWidth > element.clientWidth + 1
			);
		};
		const { scrollWidth, clientWidth } = document.documentElement;
		return [
			...(scrollWidth > clientWidth ? [`the page: ${scrollWidth} > ${clientWidth}`] : []),
			...[...document.body.querySelectorAll('*')]
				.filter((element) => isCut(element) || isBefore(element) || isNarrow(element))
				.map((cut) => cut.outerHTML)
		];
	});

/** What is pressed with a finger, and is smaller than 44 pixels. */
const small = (page: Page) =>
	page.evaluate(() => {
		const targets = document.querySelectorAll<HTMLElement>('a, button, label:has(input), input');
		return [...targets]
			.filter((target) => target.checkVisibility() && !target.classList.contains('unseen'))
			.filter((target) => {
				// A switch is pressed anywhere on its line.
				const area = target.role === 'switch' ? target.parentElement! : target;
				const { width, height } = area.getBoundingClientRect();
				return width < 44 || height < 44;
			})
			.map((target) => target.outerHTML);
	});

for (const [name, { open }] of Object.entries(screens)) {
	test(name, async ({ page, chapiton }) => {
		test.slow();
		await open({ page, chapiton });
		await expect(page.locator('h1')).toBeVisible();
		await expect(page.locator('#splash')).toBeHidden();

		for (const [size, viewport] of Object.entries(sizes)) {
			await page.setViewportSize(viewport);
			for (const colorScheme of ['dark', 'light'] as const) {
				await page.emulateMedia({ colorScheme });
				await page.screenshot({
					path: `test-results/pictures/${name}-${size}-${colorScheme}.png`,
					animations: 'disabled'
				});
				const { violations } = await new AxeBuilder({ page }).analyze();
				expect(violations, `${size}, ${colorScheme}`).toEqual([]);
			}
			expect(await small(page), size).toEqual([]);
			await expect.poll(() => lost(page), size).toEqual([]);
		}

		await page.setViewportSize({ width: 320, height: 640 });
		await expect.poll(() => lost(page), '320 pixels').toEqual([]);
		await page.setViewportSize(sizes.phone);
		await page.addStyleTag({ content: ':root { font-size: 200% !important }' });
		await expect.poll(() => lost(page), '200 %').toEqual([]);
	});
}
