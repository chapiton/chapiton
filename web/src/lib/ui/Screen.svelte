<script lang="ts">
	import type { Snippet } from 'svelte';
	import { goBack } from '#lib/back.ts';
	import { text } from '#lib/text/common.ts';
	import Icon from './Icon.svelte';
	import Logo from './Logo.svelte';
	import Title from './Title.svelte';

	interface Props {
		title: string;
		intro?: string;
		/** Shows "Back", to where the person was. This address is for whoever opened
		 * the page directly. */
		back?: string;
		/** The name of the page at `back`: the button then always leads there. */
		above?: string;
		/** The python, on the pages where people arrive. */
		logo?: boolean;
		children?: Snippet;
	}

	/** One column: a form, some settings, a sentence. */
	let { title, intro, back, above, logo = false, children }: Props = $props();
</script>

<div class="screen">
	{#if above}
		<a class="back" href={back}><Icon name="left" />{above}</a>
	{:else if back}
		<button type="button" class="back" onclick={() => goBack(back)}>
			<Icon name="left" />{text.back}
		</button>
	{/if}
	{#if logo}<Logo />{/if}
	<header>
		<Title {title} />
		{#if intro}<p>{intro}</p>{/if}
	</header>
	{@render children?.()}
</div>

<style>
	.screen {
		--size: 7rem;
		display: flex;
		flex-direction: column;
		gap: 1.5rem;
		max-inline-size: 28rem;
		margin-inline: auto;
	}

	.back {
		display: flex;
		align-items: center;
		align-self: start;
		gap: 0.375rem;
		min-block-size: 3rem;
		margin: 0 0 -1rem -0.75rem;
		padding: 0 0.75rem 0 0.625rem;
		border: 0;
		border-radius: 0.625rem;
		background: transparent;
		color: var(--ink);
		font: inherit;
		font-weight: 700;
		text-decoration: none;
		cursor: pointer;
	}

	header {
		display: flex;
		flex-direction: column;
		gap: 0.625rem;
	}

	p {
		color: var(--quiet);
		font-size: 1.125rem;
	}

	.screen > :global(:is(form, section)) {
		display: flex;
		flex-direction: column;
		gap: 1.5rem;
	}

	.screen > :global(section) {
		gap: 0.5rem;
	}
</style>
