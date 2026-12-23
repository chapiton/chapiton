<script lang="ts">
	import { isRedirect } from '@sveltejs/kit';
	import { items, type Page, type Sort } from '#lib/api/library.ts';
	import Book from '#lib/Book.svelte';
	import { text as common } from '#lib/text/common.ts';
	import { text } from '#lib/text/library.ts';
	import Title from '#lib/ui/Title.svelte';
	import type { PageProps } from './$types';

	interface List {
		pages: Page[];
		phase: 'ready' | 'loading' | 'failed';
	}

	let { data }: PageProps = $props();

	// Starts again from the first page when another list is opened.
	let list = $derived<List>({ pages: [data.first], phase: 'ready' });
	let next = $derived(list.pages.at(-1)?.next);

	const sorts: { value: Sort; label: string }[] = [
		{ value: 'title', label: text.byTitle },
		{ value: 'added', label: text.recentlyAdded }
	];

	async function more() {
		if (!next || list.phase === 'loading') return;
		const { first, library, sort } = data;
		const { pages } = list;
		list = { pages, phase: 'loading' };
		let result: List;
		try {
			const page = await items(library.id, { sort, after: next });
			result = { pages: [...pages, page], phase: 'ready' };
		} catch (error) {
			if (isRedirect(error)) throw error;
			result = { pages, phase: 'failed' };
		}
		// Another list may have been opened in the meantime.
		if (first === data.first) list = result;
	}

	function whenNear(end: Element) {
		const observer = new IntersectionObserver(
			(entries) => {
				if (entries.some((entry) => entry.isIntersecting)) more();
			},
			{ rootMargin: '800px' }
		);
		observer.observe(end);
		return () => observer.disconnect();
	}
</script>

<header>
	<Title title={data.library.name} />
	<p>{text.books(data.library.items)}</p>
	{#if data.first.items.length > 0}
		<nav class="sorts" aria-label={text.sort}>
			{#each sorts as { value, label } (value)}
				<a
					href="/library/{data.library.id}?sort={value}"
					aria-current={value === data.sort ? 'true' : undefined}>{label}</a
				>
			{/each}
		</nav>
	{/if}
</header>

{#if data.libraries.length > 1}
	<nav class="libraries" aria-label={text.libraries}>
		{#each data.libraries as { id, name } (id)}
			<a
				href="/library/{id}?sort={data.sort}"
				aria-current={id === data.library.id ? 'page' : undefined}>{name}</a
			>
		{/each}
	</nav>
{/if}

{#if data.first.items.length === 0}
	<p>{text.noBook}</p>
{:else}
	<ul>
		{#each list.pages as page (page)}
			{#each page.items as item (item.id)}
				<li class={{ later: page !== data.first }}><Book {item} /></li>
			{/each}
		{/each}
	</ul>
{/if}

{#if list.phase === 'failed'}
	<button type="button" onclick={more}>{text.more}</button>
{:else if next}
	{#key next}<div {@attach whenNear}></div>{/key}
{/if}
<p role="status">
	{#if list.phase === 'loading'}{text.loading}{:else if list.phase === 'failed'}<span
			>{common.noAnswer}</span
		>{/if}
</p>

<style>
	header {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0.25rem 1rem;
	}

	p {
		color: var(--quiet);
	}

	.sorts {
		display: flex;
		gap: 0.25rem 1.25rem;
		inline-size: 100%;
	}

	@media (width >= 700px) {
		.sorts {
			inline-size: auto;
			margin-inline-start: auto;
		}
	}

	.sorts a {
		padding-block: 0.75rem;
		font-size: 0.9375rem;
		font-weight: 600;
		color: var(--quiet);
		text-decoration: none;
	}

	.sorts a:hover {
		color: var(--ink);
	}

	.sorts a[aria-current] {
		color: var(--ink);
		text-decoration: underline;
		text-decoration-thickness: 2px;
		text-underline-offset: 0.375em;
	}

	.libraries {
		display: flex;
		gap: 0.5rem;
		margin: 0.875rem calc(-1 * var(--gutter)) 0;
		padding: 0.25rem var(--gutter);
		overflow-x: auto;
		scrollbar-width: none;
	}

	.libraries a {
		flex: none;
		display: flex;
		align-items: center;
		min-block-size: 2.75rem;
		padding-inline: 1.125rem;
		border-radius: 1.375rem;
		background: var(--raised);
		color: var(--ink);
		font-size: 0.9375rem;
		font-weight: 600;
		text-decoration: none;
	}

	.libraries a[aria-current] {
		background: var(--ink);
		color: var(--ground);
	}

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

	/* Books out of sight cost nothing to lay out, however long the list. The
	   first page is in sight at once, so it is left alone. */
	.later {
		content-visibility: auto;
		contain-intrinsic-size: auto none auto 15rem;
	}

	button {
		display: block;
		min-block-size: 2.75rem;
		margin: 1.5rem auto 0;
		padding-inline: 1.25rem;
		border: 0;
		border-radius: 1.375rem;
		background: var(--ink);
		color: var(--ground);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}

	[role='status'] {
		min-block-size: 1.4em;
		margin-block-start: 1rem;
		text-align: center;
	}

	[role='status'] span {
		color: var(--error);
	}
</style>
