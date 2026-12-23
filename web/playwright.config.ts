import { defineConfig } from '@playwright/test';

/** Each test starts its own server: see tests/chapiton.ts. */
export default defineConfig({
	testDir: 'tests',
	outputDir: 'test-results/failures',
	workers: 2,
	fullyParallel: true,
	forbidOnly: Boolean(process.env.CI),
	reporter: 'list',
	timeout: 20_000,
	expect: { timeout: 5_000 },
	use: { locale: 'fr-FR', reducedMotion: 'reduce', trace: 'retain-on-failure' }
});
