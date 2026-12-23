<script lang="ts">
	import { MediaQuery } from 'svelte/reactivity';
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { display, textScale } from '#lib/display.svelte.ts';
	import { leave } from '#lib/leave.ts';
	import { app, text } from '#lib/text/common.ts';
	import Icon, { type IconName } from '#lib/ui/Icon.svelte';
	import Logo from '#lib/ui/Logo.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import { Work } from '#lib/work.svelte.ts';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	// Not only a matter of style: the keyboard goes through the page in the order
	// of the eye, so the tabs are not at the same place in both. A larger text
	// needs a larger screen to have all of it in one line.
	const wide = $derived(new MediaQuery(`width >= ${64 * textScale[display.text]}rem`));

	/** Three at most. */
	const tabs: { href: string; icon: IconName; label: string }[] = [
		{ href: '/', icon: 'home', label: text.home },
		{ href: '/library', icon: 'books', label: text.library },
		{ href: '/requests', icon: 'ask', label: text.requests }
	];

	const isCurrent = (href: string) =>
		href === '/' ? page.url.pathname === '/' : page.url.pathname.startsWith(href);

	let menu: HTMLElement;
	afterNavigate(() => menu.hidePopover());

	const leaving = new Work();
</script>

{#snippet navigation()}
	<nav aria-label={text.navigation}>
		{#each tabs as { href, icon, label } (href)}
			<a {href} aria-current={isCurrent(href) ? 'page' : undefined}>
				{#if !wide.current}<Icon name={icon} />{/if}{label}
			</a>
		{/each}
	</nav>
{/snippet}

<div class={['shell', { wide: wide.current }]}>
	<header>
		<a class="brand" href="/">
			<Logo />
			<span class={{ unseen: !wide.current }}>{app}</span>
		</a>
		{#if wide.current}{@render navigation()}{/if}
		<form role="search" action="/search">
			<Icon name="search" />
			<input
				type="search"
				name="q"
				aria-label={text.search}
				placeholder={text.search}
				value={page.url.searchParams.get('q')}
				maxlength="200"
				required
			/>
		</form>
		<button class="person" type="button" popovertarget="menu">
			<Icon name="person" />
			{#if wide.current}<span class="name">{data.user.name}</span>{:else}
				<span class="unseen">{text.account(data.user.name)}</span>
			{/if}
		</button>
		<ul id="menu" popover bind:this={menu}>
			<li><a href="/display">{text.display}</a></li>
			<li><a href="/account">{text.mySignIn}</a></li>
			{#if data.user.role === 'admin'}
				<li><a href="/settings">{text.settings}</a></li>
			{/if}
			<li>
				<button
					type="button"
					popovertarget="menu"
					popovertargetaction="hide"
					onclick={() => leaving.run(leave)}
				>
					{text.signOut}
				</button>
			</li>
		</ul>
	</header>
	<main>
		<Problem text={leaving.problem} />
		{@render children()}
	</main>
	{#if !wide.current}{@render navigation()}{/if}
</div>

<style>
	.shell {
		position: relative;
		display: flex;
		flex-direction: column;
		min-block-size: 100dvh;
	}

	header {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.875rem;
		padding: max(1.125rem, env(safe-area-inset-top, 0px)) var(--gutter) 0;
	}

	/* A page with its own way back needs nothing else at the top of a phone. */
	.shell:not(.wide):has(:global(.back)) header {
		display: none;
	}

	main {
		flex: 1;
		min-inline-size: 0;
		padding: 1.25rem var(--gutter) 2rem;
	}

	.brand {
		display: flex;
		align-items: center;
		min-block-size: 2.75rem;
		gap: 0.875rem;
		font-size: 1.75rem;
		font-weight: 800;
		letter-spacing: -0.03em;
		text-decoration: none;
	}

	form {
		flex: 1 1 8rem;
		display: flex;
		align-items: center;
		gap: 0.75rem;
		box-sizing: border-box;
		min-inline-size: 0;
		min-block-size: 3.25rem;
		padding-inline: 1.125rem;
		border: 2px solid var(--edge);
		border-radius: 1.625rem;
		background: var(--raised);
		color: var(--quiet);
	}

	form:has(:focus) {
		outline: 4px solid var(--focus);
		outline-offset: 1px;
	}

	input {
		flex: 1;
		align-self: stretch;
		min-inline-size: 0;
		padding: 0;
		border: 0;
		outline: 0;
		background: transparent;
		color: var(--ink);
		font: inherit;
		text-overflow: ellipsis;
	}

	input::placeholder {
		color: var(--quiet);
		opacity: 1;
	}

	.person {
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 0.5rem;
		min-inline-size: 2.75rem;
		min-block-size: 3rem;
		padding: 0 0.375rem;
		border: 0;
		border-radius: 0.625rem;
		background: transparent;
		color: var(--ink);
		font: inherit;
		font-weight: 700;
		cursor: pointer;
	}

	.name {
		max-inline-size: 10rem;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	/* Below its button, and it stays there when the page moves. */
	ul {
		position: absolute;
		inset: calc(max(1.125rem, env(safe-area-inset-top, 0px)) + 3.75rem) var(--gutter) auto auto;
		box-sizing: border-box;
		min-inline-size: min(15rem, 100vw - 2 * var(--gutter));
		max-inline-size: calc(100vw - 2 * var(--gutter));
		margin: 0;
		padding: 0.5rem;
		border: 2px solid var(--line);
		border-radius: 1.125rem;
		background: var(--ground);
		color: var(--ink);
		list-style: none;
	}

	li > * {
		display: flex;
		align-items: center;
		box-sizing: border-box;
		inline-size: 100%;
		min-block-size: 3.25rem;
		padding: 0.5rem 1rem;
		border: 0;
		border-radius: 0.75rem;
		background: transparent;
		color: var(--ink);
		font: inherit;
		font-size: 1.125rem;
		font-weight: 600;
		text-align: start;
		text-decoration: none;
		cursor: pointer;
	}

	li > :hover {
		background: var(--raised);
	}

	li > :focus-visible {
		outline-offset: -4px;
	}

	/* Phone: at the bottom, within reach of the thumb. */
	nav {
		position: sticky;
		inset-block-end: 0;
		z-index: 1;
		display: flex;
		padding-block-end: env(safe-area-inset-bottom, 0px);
		border-block-start: 1px solid var(--hairline);
		background: var(--side);
	}

	/* Nearly nothing would be left for the page. */
	@media (height < 30rem) {
		nav {
			position: static;
		}
	}

	/* Each tab has the place that its word needs: a very large text fits whole. */
	nav a {
		position: relative;
		flex: 1 1 auto;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: flex-end;
		gap: 0.25rem;
		box-sizing: border-box;
		min-block-size: 5.75rem;
		padding: 1.75rem 0 0.75rem;
		color: var(--quiet);
		font-size: min(0.9375rem, 6.25vw);
		font-weight: 600;
		text-align: center;
		text-decoration: none;
	}

	nav a:hover {
		color: var(--ink);
	}

	nav a:focus-visible {
		outline-offset: -4px;
	}

	nav a[aria-current] {
		color: var(--ink);
		font-weight: 800;
	}

	/* The tongue of the python. */
	nav a[aria-current]::before {
		content: '';
		position: absolute;
		inset-block-start: 0;
		inline-size: 1.25rem;
		block-size: 1.5rem;
		background: var(--flame);
		clip-path: polygon(0 0, 100% 0, 100% 100%, 50% calc(100% - 0.5rem), 0 100%);
		/* Where the system chooses the colours, it would be gone. */
		forced-color-adjust: none;
	}

	/* In one line: a long name gives way. */
	.wide header {
		flex-wrap: nowrap;
		gap: 0 1.5rem;
		padding-block: 0;
		border-block-end: 1px solid var(--hairline);
	}

	.wide main {
		padding-block-start: 2rem;
	}

	.wide nav {
		position: static;
		flex: none;
		border: 0;
		background: transparent;
	}

	.wide nav a {
		flex: none;
		flex-direction: row;
		min-block-size: 5.25rem;
		padding: 0 1.125rem;
		font-size: 1.1875rem;
	}

	.wide nav a[aria-current]::before {
		inset-inline-start: calc(50% - 0.6875rem);
		inline-size: 1.375rem;
		block-size: 1.375rem;
	}

	.wide form {
		flex: 1 0 13.75rem;
		max-inline-size: 26.25rem;
		margin-inline-start: auto;
	}

	.wide ul {
		inset-block-start: 4.75rem;
	}
</style>
