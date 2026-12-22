<script lang="ts">
	import '@fontsource-variable/figtree';
	import '../app.css';
	import { onMount } from 'svelte';
	import { navigating, page } from '$app/state';
	import Icon, { type IconName } from '#lib/Icon.svelte';
	import { app, language, text } from '#lib/messages.ts';
	import { start, wait } from '#lib/splash.ts';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	const links: { href: string; icon: IconName; label: string }[] = [
		{ href: '/', icon: 'home', label: text.home },
		{ href: '/library', icon: 'books', label: text.library }
	];

	const isCurrent = (href: string) =>
		href === '/' ? page.url.pathname === '/' : page.url.pathname.startsWith(href);

	document.documentElement.lang = language;

	onMount(start);
	$effect(() => {
		if (navigating.to) return wait();
	});
</script>

<svelte:head>
	<title>{page.data.title ? `${page.data.title} - ${app}` : app}</title>
</svelte:head>

<div class="shell">
	<nav aria-label={text.navigation}>
		<a class="brand" href="/">
			<img src="/favicon.svg" alt="" width="36" height="36" />
			{app}
		</a>
		{#each links as { href, icon, label } (href)}
			<a class="link" {href} aria-current={isCurrent(href) ? 'page' : undefined}>
				<Icon name={icon} />{label}
			</a>
		{/each}
	</nav>
	<main>{@render children()}</main>
</div>

<style>
	/* Phone: tabs at the bottom, within reach of the thumb. */
	.shell {
		--tabs: calc(3.75rem + env(safe-area-inset-bottom, 0px));
		display: flex;
		flex-direction: column;
		min-block-size: 100dvh;
	}

	:global(html) {
		scroll-padding-block-end: calc(4.5rem + env(safe-area-inset-bottom, 0px));
	}

	main {
		flex: 1;
		min-inline-size: 0;
		box-sizing: border-box;
		padding: max(1.25rem, env(safe-area-inset-top, 0px)) var(--gutter) 2rem;
	}

	nav {
		position: sticky;
		inset-block-end: 0;
		z-index: 1;
		order: 1;
		display: flex;
		box-sizing: border-box;
		min-block-size: var(--tabs);
		padding-block-end: env(safe-area-inset-bottom, 0px);
		background: var(--side);
		box-shadow: 0 -1px 0 var(--line);
	}

	.brand {
		display: none;
		align-items: center;
		color: var(--ink);
		font-weight: 800;
		letter-spacing: -0.02em;
		text-decoration: none;
	}

	.link {
		flex: 1;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 0.1875rem;
		min-inline-size: 0;
		font-size: 0.8125rem;
		font-weight: 500;
		color: var(--quiet);
		text-decoration: none;
	}

	.link:focus-visible {
		outline-offset: -3px;
	}

	.link[aria-current] {
		font-weight: 700;
		color: var(--ink);
	}

	.link[aria-current] :global(svg) {
		color: var(--accent);
	}

	/* Tablet: a rail of icons. */
	@media (width >= 700px) {
		:global(html) {
			scroll-padding-block-end: 0;
		}

		.shell {
			flex-direction: row;
		}

		nav {
			inset-block: 0 auto;
			order: 0;
			flex: 0 0 auto;
			flex-direction: column;
			gap: 0.375rem;
			inline-size: calc(6.25rem + env(safe-area-inset-left, 0px));
			block-size: 100dvh;
			overflow-y: auto;
			padding: max(1.25rem, env(safe-area-inset-top, 0px)) 0.375rem 0.75rem
				calc(0.375rem + env(safe-area-inset-left, 0px));
			box-shadow: none;
		}

		.brand {
			display: flex;
			flex-direction: column;
			gap: 0.25rem;
			padding-block-end: 1rem;
			font-size: 1.125rem;
			border-radius: 0.5rem;
		}

		.link {
			flex: none;
			min-block-size: 3.875rem;
			border-radius: 0.625rem;
		}

		.link[aria-current],
		.link:hover {
			background: light-dark(var(--line), var(--raised));
		}
	}

	/* Desktop: the full names. */
	@media (width >= 1200px) {
		nav {
			inline-size: 14.25rem;
			padding-inline: 0.75rem;
		}

		.brand {
			flex-direction: row;
			gap: 0.5rem;
			padding: 0 0.875rem 1.25rem;
			font-size: 1.625rem;
		}

		.link {
			flex-direction: row;
			justify-content: start;
			gap: 0.875rem;
			min-block-size: 2.875rem;
			padding-inline: 0.875rem;
			border-radius: 0.5rem;
			font-size: 1rem;
		}
	}
</style>
