import AxeBuilder from '@axe-core/playwright';
import type { Page } from '@playwright/test';
import {
	addAuthenticator,
	call,
	expect,
	password,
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
	/** Needs a server that knows the passkeys and the invitations. */
	passkeys?: true;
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
	const { code } = await call<{ code: string }>(page, 'POST', '/invitations', { name: '' });
	await call(page, 'POST', '/invitation', { code, name: 'Jeanne', password });
	await call(page, 'POST', '/session', { name: 'Zoé', password, device: 'Mac' });
}

async function openJeanne(setting: Setting) {
	await setUpWithJeanne(setting);
	await setting.page.goto('/settings/people/2');
}

async function openInvitation(setting: Setting, whom: { name: string } | { user: number }) {
	const { page } = setting;
	await setUpWithJeanne(setting);
	const { code } = await call<{ code: string }>(page, 'POST', '/invitations', whom);
	await page.goto(`/invitation#${code}`);
}

async function openAccount(setting: Setting) {
	await setUpWithJeanne(setting);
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
	'sign-in-offer': { passkeys: true, open: goTo('/passkey') },
	'invitation-new': {
		passkeys: true,
		open: (setting) => openInvitation(setting, { name: 'Marcel' })
	},
	'invitation-known': { passkeys: true, open: (setting) => openInvitation(setting, { user: 2 }) },
	'invitation-dead': { passkeys: true, open: ({ page }) => page.goto('/invitation#nothing') },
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
		passkeys: true,
		async open(setting) {
			await addAuthenticator(setting.page);
			await openAccount(setting);
			await press(setting.page, 'Ajouter une clé d’accès');
			await expect(setting.page.getByRole('button', { name: /^Retirer/ })).toBeVisible();
		}
	},
	'account-remove-passkey': {
		passkeys: true,
		async open(setting) {
			await screens.account.open(setting);
			await press(setting.page, /^Retirer/);
		}
	},
	'account-password': {
		passkeys: true,
		async open(setting) {
			await openAccount(setting);
			await call(setting.page, 'POST', '/invitations', { name: 'Marcel' });
			await setting.page.reload();
			await press(setting.page, 'Changer');
		}
	},
	'account-proof': {
		passkeys: true,
		async open(setting) {
			await openAccount(setting);
			await setting.page.route('**/api/v1/me/sessions/*', (route) =>
				route.fulfill({ status: 403, json: { error: 'prove it', reason: 'proof' } })
			);
			await press(setting.page, /^Déconnecter/);
		}
	},
	settings: { passkeys: true, open: goTo('/settings') },
	people: {
		passkeys: true,
		async open(setting) {
			await setUpWithJeanne(setting);
			await call(setting.page, 'POST', '/invitations', { name: 'Marcel' });
			await call(setting.page, 'POST', '/invitations', { user: 2 });
			await setting.page.goto('/settings/people');
		}
	},
	'people-invite': {
		passkeys: true,
		async open(setting) {
			await setUpWithJeanne(setting);
			await setting.page.goto('/settings/people');
			await press(setting.page, 'Inviter quelqu’un');
		}
	},
	person: { passkeys: true, open: openJeanne },
	'person-new-link': {
		passkeys: true,
		async open(setting) {
			await openJeanne(setting);
			await press(setting.page, 'Créer un nouveau lien');
			await expect(setting.page.getByText(/\/invitation#/)).toBeVisible();
		}
	},
	'person-closed': {
		passkeys: true,
		async open(setting) {
			await openJeanne(setting);
			await press(setting.page, 'Fermer le compte');
			await expect(setting.page.getByRole('button', { name: 'Rouvrir le compte' })).toBeVisible();
		}
	},
	'person-remove': {
		passkeys: true,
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

for (const [name, { open, passkeys }] of Object.entries(screens)) {
	test(name, async ({ page, chapiton }) => {
		test.skip(Boolean(passkeys) && !chapiton.knowsPasskeys, 'this server does not know it');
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
