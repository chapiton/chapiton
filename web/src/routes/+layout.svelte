<script lang="ts">
	import '@fontsource-variable/figtree';
	import '../app.css';
	import { onMount } from 'svelte';
	import { isRedirect } from '@sveltejs/kit';
	import { afterNavigate, goto, refreshAll } from '$app/navigation';
	import { navigating, page } from '$app/state';
	import '#lib/display.svelte.ts';
	import { focusTitle } from '#lib/focus.ts';
	import { message } from '#lib/message.svelte.ts';
	import Proof from '#lib/Proof.svelte';
	import { proof } from '#lib/proof.svelte.ts';
	import { start, wait } from '#lib/splash.ts';
	import { isWritten, read } from '#lib/store.ts';
	import { language } from '#lib/text/language.ts';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	document.documentElement.lang = language;

	onMount(start);
	$effect(() => {
		if (navigating.to) return wait();
	});

	afterNavigate((done) => {
		if (done.type !== 'enter') focusTitle();
		if (done.type !== 'popstate' || done.to?.url.href === location.href) return;
		// The way back to a page that sends elsewhere, such as the sign-in, leaves the
		// old address in the browser.
		history.replaceState(history.state, '', done.to?.url);
		// It sent them to where they were: this press of Back would show nothing. But it
		// does not lead out of Chapiton by itself.
		const isSame = done.from?.url.href === done.to?.url.href;
		if (isSame && done.delta === -1 && window.navigation?.canGoBack) history.back();
	});

	/** A page that the browser kept whole may belong to somebody who has left since. */
	function comeBack({ persisted }: PageTransitionEvent) {
		if (persisted && page.data.user) refreshAll();
	}

	/** Another tab let somebody else in. What is done here would be done in their account. */
	function follow(event: StorageEvent) {
		const { user } = page.data;
		if (user && isWritten(event, 'person') && read('person', user.id) !== user.id) {
			location.reload();
		}
	}

	/** An action of somebody who is not signed in any more. */
	function signInFirst(event: PromiseRejectionEvent) {
		if (!isRedirect(event.reason)) return;
		event.preventDefault();
		goto(event.reason.location);
	}
</script>

<svelte:window onunhandledrejection={signInFirst} onpageshow={comeBack} onstorage={follow} />

{@render children()}
{#if proof.answer && page.data.user}<Proof user={page.data.user} />{/if}

<p role="status">{#key message.count}{message.text}{/key}</p>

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
