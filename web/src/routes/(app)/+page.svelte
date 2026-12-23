<script lang="ts">
	import Book from '#lib/Book.svelte';
	import { text as common } from '#lib/text/common.ts';
	import { text } from '#lib/text/library.ts';
	import Title from '#lib/ui/Title.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<Title title={common.home} />

{#each data.shelves as { library, items } (library.id)}
	<section aria-labelledby="shelf-{library.id}">
		<header>
			<h2 id="shelf-{library.id}">
				{data.shelves.length > 1 ? text.recentlyAddedTo(library.name) : text.recentlyAdded}
			</h2>
			<a href="/library/{library.id}?sort=added" aria-describedby="shelf-{library.id}">
				{text.seeAll}
			</a>
		</header>
		<ul>
			{#each items as item (item.id)}
				<li><Book {item} /></li>
			{/each}
		</ul>
	</section>
{:else}
	<p>{text.noBook}</p>
{/each}

<style>
	section {
		margin-block-start: 1.625rem;
	}

	header {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: 1rem;
		margin-block-end: 0.75rem;
	}

	a {
		flex: none;
		padding-block: 0.75rem;
		font-size: 0.9375rem;
		font-weight: 600;
		color: var(--quiet);
		text-decoration: none;
	}

	a:hover {
		color: var(--ink);
	}

	/* The books go on to the edge of the screen: it shows that there are more. */
	ul {
		display: grid;
		grid-auto-flow: column;
		grid-auto-columns: clamp(8.625rem, 13vw, 11rem);
		gap: 1.125rem;
		margin: 0 calc(-1 * var(--gutter));
		padding: 0 var(--gutter);
		list-style: none;
		overflow-x: auto;
		scrollbar-width: none;
	}

	p {
		margin-block-start: 1rem;
		color: var(--quiet);
	}
</style>
