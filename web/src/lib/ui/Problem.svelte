<script lang="ts">
	import Icon from './Icon.svelte';

	/** What happened, then what to do. It is in the page before the text comes:
	 * this is what makes it read out. */
	let { text = '', id }: { text?: string; id?: string } = $props();
</script>

<p {id} role="alert" class={{ none: !text }}>
	{#if text}<Icon name="warning" /><span>{text}</span>{/if}
</p>

<style>
	p {
		display: flex;
		gap: 0.5rem;
		color: var(--error);
		font-size: 1rem;
		font-weight: 600;
		line-height: 1.35;
	}

	/* Takes no place between the lines of a form. */
	.none {
		position: absolute;
	}

	p :global(svg) {
		inline-size: 1.375rem;
		block-size: 1.375rem;
	}
</style>
