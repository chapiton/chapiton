<script lang="ts">
	import '@fontsource-variable/figtree';
	import '../app.css';
	import { onMount } from 'svelte';
	import { isRedirect } from '@sveltejs/kit';
	import { afterNavigate, goto } from '$app/navigation';
	import { navigating, page } from '$app/state';
	import '#lib/display.svelte.ts';
	import { message } from '#lib/message.svelte.ts';
	import Proof from '#lib/Proof.svelte';
	import { proof } from '#lib/proof.svelte.ts';
	import { start, wait } from '#lib/splash.ts';
	import { language } from '#lib/text/language.ts';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	document.documentElement.lang = language;

	onMount(start);
	$effect(() => {
		if (navigating.to) return wait();
	});

	// Whoever does not see the page hears its title, and starts from there.
	afterNavigate(({ type }) => {
		if (type !== 'enter') document.querySelector('h1')?.focus({ preventScroll: true });
	});

	/** An action of somebody who is not signed in any more. */
	function signInFirst(event: PromiseRejectionEvent) {
		if (!isRedirect(event.reason)) return;
		event.preventDefault();
		goto(event.reason.location);
	}
</script>

<svelte:window onunhandledrejection={signInFirst} />

{@render children()}
{#if proof.answer && page.data.user}<Proof user={page.data.user} />{/if}

<p role="status">{message.text}</p>

<style>
	p {
		position: fixed;
		inset-inline: 0;
		inset-block-end: calc(7rem + env(safe-area-inset-bottom, 0px));
		z-index: 2;
		inline-size: fit-content;
		max-inline-size: min(28rem, 100vw - 2rem);
		box-sizing: border-box;
		margin-inline: auto;
		padding: 0.875rem 1.5rem;
		border: 2px solid var(--ground);
		border-radius: 1rem;
		background: var(--ink);
		color: var(--ground);
		font-weight: 700;
		text-align: center;
		pointer-events: none;
	}

	/* Still there for a screen reader, which must know it before it speaks. */
	p:empty {
		clip-path: inset(50%);
	}
</style>
