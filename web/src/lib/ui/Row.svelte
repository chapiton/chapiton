<script lang="ts">
	import type { Snippet } from 'svelte';
	import Icon, { type IconName } from './Icon.svelte';
	import Initial from './Initial.svelte';

	interface Props {
		/** Without one, the initial of the title: for a person. */
		icon?: IconName;
		title: string;
		text?: string;
		/** The whole line opens this address. */
		href?: string;
		/** Or what can be done with it: a quiet button. */
		children?: Snippet;
	}

	/** A line of a list. */
	let { icon, title, text, href, children }: Props = $props();
</script>

{#snippet inside()}
	{#if icon}
		<Icon name={icon} />
	{:else}
		<Initial name={title} />
	{/if}
	<span class="words">
		<strong>{title}</strong>
		{#if text}<span>{text}</span>{/if}
	</span>
{/snippet}

{#if href}
	<a class="row" {href}>{@render inside()}<Icon name="right" /></a>
{:else}
	<div class="row">{@render inside()}{@render children?.()}</div>
{/if}

<style>
	.row {
		display: flex;
		align-items: center;
		gap: 0.875rem;
		min-block-size: 4.25rem;
	}

	/* With a very large text, the button goes below. */
	div {
		flex-wrap: wrap;
	}

	a {
		box-sizing: border-box;
		padding-block: 0.5rem;
		border-block-end: 1px solid var(--hairline);
		text-decoration: none;
	}

	a:hover {
		border-color: var(--ink);
	}

	.words {
		flex: 1 1 7rem;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
		line-height: 1.3;
	}

	strong {
		font-size: 1.125rem;
	}

	.words span {
		color: var(--quiet);
		font-size: 1rem;
	}
</style>
