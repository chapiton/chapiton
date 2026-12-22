<script lang="ts">
	import { text } from '#lib/messages.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<h1>{text.libraries}</h1>

{#if data.libraries.length === 0}
	<p>{text.noLibrary}</p>
{:else}
	<ul>
		{#each data.libraries as library (library.id)}
			<li>
				<a href="/library/{library.id}">{library.name}</a>
				<span>{text.books(library.items)}</span>
			</li>
		{/each}
	</ul>
{/if}

<style>
	ul {
		list-style: none;
		padding: 0;
	}

	li {
		display: flex;
		justify-content: space-between;
		gap: 1rem;
		padding-block: 0.75rem;
		border-block-end: 1px solid var(--line);
	}

	span {
		color: var(--quiet);
	}
</style>
