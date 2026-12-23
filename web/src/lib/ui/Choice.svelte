<script lang="ts" generics="T extends string">
	import type { Snippet } from 'svelte';
	import Icon from './Icon.svelte';

	interface Option {
		value: T;
		name: string;
	}

	interface Props {
		/** What is chosen. */
		label: string;
		options: Option[];
		value: T;
		/** Draws an option in another way than with its name. */
		option?: Snippet<[Option]>;
	}

	let { label, options, value = $bindable(), option }: Props = $props();

	const id = $props.id();
</script>

<fieldset>
	<legend>{label}</legend>
	<div>
		{#each options as one (one.value)}
			<label>
				<input class="unseen" type="radio" name={id} value={one.value} bind:group={value} />
				{#if one.value === value}<Icon name="check" />{/if}
				{#if option}
					<span class="unseen">{one.name}</span>
					<span aria-hidden="true">{@render option(one)}</span>
				{:else}
					{one.name}
				{/if}
			</label>
		{/each}
	</div>
</fieldset>

<style>
	fieldset {
		min-inline-size: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}

	legend {
		margin-block-end: 0.5625rem;
		padding: 0;
		font-size: 1.125rem;
		font-weight: 700;
	}

	div {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(6.25rem, 100%), 1fr));
		gap: 0.25rem;
		padding: 0.25rem;
		border: 2px solid var(--edge);
		border-radius: 1rem;
		background: var(--raised);
	}

	label {
		position: relative;
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 0.375rem;
		min-block-size: 3.5rem;
		padding: 0 0.375rem;
		border-radius: 0.75rem;
		font-weight: 700;
		cursor: pointer;
	}

	label:has(:checked) {
		background: var(--ink);
		color: var(--ground);
	}

	label:has(:focus-visible) {
		outline: 4px solid var(--focus);
		outline-offset: 3px;
	}

	label :global(svg) {
		inline-size: 1.25rem;
		block-size: 1.25rem;
		stroke-width: 3;
	}
</style>
