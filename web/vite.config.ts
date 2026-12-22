import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [
		sveltekit({
			compilerOptions: { runes: true },
			// The server embeds the result: it answers with 200.html for every
			// address that the page handles, and with the .br files as they are.
			adapter: adapter({ fallback: '200.html', precompress: true })
		})
	],
	server: {
		proxy: { '/api': 'http://127.0.0.1:7733' }
	}
});
