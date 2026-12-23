<script lang="ts">
	import type { Snippet } from 'svelte';

	/** The pages before the sign-in: nothing but themselves. */
	let { children }: { children: Snippet } = $props();
</script>

<main>{@render children()}</main>

<style>
	main {
		box-sizing: border-box;
		min-block-size: 100dvh;
		padding: max(0.75rem, env(safe-area-inset-top, 0px)) 1.5rem 2rem;
	}

	/* A page with the python starts lower: there is nothing above it. */
	main:not(:has(:global(.back))) {
		padding-block-start: clamp(1.5rem, 7vh, 6rem);
	}
</style>
