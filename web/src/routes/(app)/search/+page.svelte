<script lang="ts">
	import Book from '#lib/Book.svelte';
	import { text } from '#lib/text/library.ts';
	import Title from '#lib/ui/Title.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<Title title={text.found(data.query)} />
<ul>
	{#each data.books as item (item.id)}
		<li><Book {item} /></li>
	{:else}
		<li class="nothing">{text.nothingFound}</li>
	{/each}
</ul>

<style>
	ul {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(9.125rem, 44%), 1fr));
		gap: 1.5rem 1.25rem;
		margin: 1.25rem 0 0;
		padding: 0;
		list-style: none;
	}

	li {
		min-inline-size: 0;
	}

	.nothing {
		grid-column: 1 / -1;
		max-inline-size: 28rem;
		color: var(--quiet);
		font-size: 1.125rem;
	}
</style>
