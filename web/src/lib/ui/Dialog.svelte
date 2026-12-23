<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		title: string;
		/** Asked by the person, with a key or with the way back of a phone. */
		onclose: () => void;
		children: Snippet;
	}

	/** Open as long as it is in the page: `{#if removing}<Dialog …>{/if}`. It needs
	 * a button that closes it: a phone may have no key and no way back for this. */
	let { title, onclose, children }: Props = $props();

	const id = $props.id();

	function open(dialog: HTMLDialogElement) {
		const before = document.activeElement;
		dialog.showModal();
		return () => before instanceof HTMLElement && before.focus();
	}
</script>

<dialog aria-labelledby={id} {onclose} {@attach open}>
	<!-- The title gets the focus first, so that nothing is pressed by mistake. -->
	<h2 {id} tabindex="-1" autofocus>{title}</h2>
	{@render children()}
</dialog>

<style>
	dialog {
		display: flex;
		flex-direction: column;
		gap: 1.25rem;
		box-sizing: border-box;
		inline-size: min(28rem, 100vw - 2rem);
		max-block-size: calc(100dvh - 2rem);
		/* With a very large text, the place is for the words. */
		padding: min(1.5rem, 7.5vw);
		overflow-y: auto;
		border: 2px solid var(--line);
		border-radius: 1.25rem;
		background: var(--ground);
		color: var(--ink);
	}

	/* What does not fit is scrolled to: nothing is squeezed. */
	dialog > :global(*) {
		flex: none;
	}

	dialog::backdrop {
		background: rgb(0 0 0 / 0.6);
	}

	h2 {
		font-size: 1.5rem;
		font-weight: 800;
		outline: 0;
	}

	dialog > :global(:is(form, div)) {
		display: flex;
		flex-direction: column;
		gap: 1.25rem;
	}
</style>
