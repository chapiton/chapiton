<script lang="ts">
	import '../app.css';
	import { language } from '#lib/messages.ts';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	document.documentElement.lang = language;
</script>

<svelte:head><title>Veillée</title></svelte:head>

<header><a href="/">Veillée</a></header>
<main>{@render children()}</main>

<style>
	header,
	main {
		max-inline-size: 60rem;
		margin-inline: auto;
		padding: 1rem;
	}

	header a {
		font-size: 1.25rem;
		font-weight: 700;
		color: var(--ink);
		text-decoration: none;
	}
</style>
