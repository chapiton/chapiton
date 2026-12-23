<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLAnchorAttributes, HTMLButtonAttributes } from 'svelte/elements';
	import Icon, { type IconName } from './Icon.svelte';

	type Props = {
		/** `main`: what most people want here, once in a screen. `other`: another
		 * way. `quiet`: beside something, or rare. */
		kind?: 'main' | 'other' | 'quiet';
		icon?: IconName;
		/** Its action is running. It keeps the focus, so it is not `disabled`. */
		busy?: boolean;
		children: Snippet;
	} & (HTMLButtonAttributes | (HTMLAnchorAttributes & { href: string }));

	let { kind = 'main', icon, busy = false, children, ...rest }: Props = $props();
</script>

{#snippet inside()}
	{#if icon}<Icon name={icon} />{/if}
	<span>{@render children()}</span>
{/snippet}

<!-- With an address it is a link: it opens in another tab, and can be copied. -->
{#if 'href' in rest}
	<a {...rest} class={kind}>{@render inside()}</a>
{:else}
	<button type="button" {...rest as HTMLButtonAttributes} class={kind} aria-disabled={busy}>
		{@render inside()}
	</button>
{/if}

<style>
	a,
	button {
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 0.75rem;
		box-sizing: border-box;
		min-block-size: 3.75rem;
		padding: 0.5rem min(1.5rem, 7.5vw);
		border: 3px solid var(--line);
		border-radius: 2rem;
		background: transparent;
		color: var(--ink);
		font: inherit;
		font-size: 1.1875rem;
		font-weight: 700;
		line-height: 1.25;
		text-align: center;
		text-decoration: none;
		cursor: pointer;
	}

	span {
		min-inline-size: 0;
	}

	.main {
		min-block-size: 4rem;
		border-color: var(--ink);
		background: var(--ink);
		color: var(--ground);
		font-size: 1.25rem;
	}

	.quiet {
		justify-content: start;
		min-block-size: 3rem;
		padding: 0.25rem 0;
		border: 0;
		border-radius: 0.5rem;
		font-size: 1.0625rem;
		text-decoration: underline;
		text-underline-offset: 0.3em;
	}

	:is(a, button):hover {
		border-color: var(--ink);
	}

	.main:hover {
		background: color-mix(in srgb, var(--ink) 88%, var(--ground));
	}

	[aria-disabled='true'] {
		cursor: progress;
		opacity: 0.7;
	}
</style>
