<script lang="ts">
	import { items, type Page } from '#lib/api.ts';
	import { duration, text } from '#lib/messages.ts';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	// Goes back to the first page alone when another library is opened.
	let pages = $derived<Page[]>([data.first]);
	let next = $derived(pages.at(-1)?.next);
	let phase = $state.raw<'ready' | 'loading' | 'failed'>('ready');

	async function more() {
		const library = data.library.id;
		phase = 'loading';
		try {
			const page = await items(library, next);
			if (library === data.library.id) pages = [...pages, page];
			phase = 'ready';
		} catch {
			phase = 'failed';
		}
	}
</script>

<h1>{data.library.name}</h1>
<p>{text.books(data.library.items)}</p>

{#if data.first.items.length === 0}
	<p>{text.noBook}</p>
{/if}

<ul>
	{#each pages as page (page)}
		{#each page.items as item (item.id)}
			<li class={{ later: page !== data.first }}>
				<strong>{item.title}</strong>
				<span>{item.author}</span>
				{#if item.duration_ms > 0}<span>{duration(item.duration_ms)}</span>{/if}
			</li>
		{/each}
	{/each}
</ul>

{#if next}
	<button type="button" onclick={more} disabled={phase === 'loading'}>{text.more}</button>
{/if}
<p role="status">
	{#if phase === 'loading'}{text.loading}{:else if phase === 'failed'}{text.failed}{/if}
</p>

<style>
	p,
	span {
		color: var(--quiet);
	}

	ul {
		list-style: none;
		padding: 0;
	}

	li {
		display: grid;
		grid-template-columns: 1fr auto;
		column-gap: 1rem;
		padding-block: 0.6rem;
		border-block-end: 1px solid var(--line);
	}

	/* Rows out of sight cost nothing to lay out, however long the list. The
	   first page is in sight at once, so it is left alone. */
	.later {
		content-visibility: auto;
		contain-intrinsic-size: auto none auto 4rem;
	}

	strong {
		grid-column: 1 / -1;
		overflow-wrap: anywhere;
	}

	button {
		font: inherit;
		padding: 0.6rem 1.2rem;
		border: 1px solid var(--line);
		border-radius: 0.5rem;
		background: transparent;
		color: var(--ember);
		cursor: pointer;
	}

	button:disabled {
		cursor: progress;
		opacity: 0.6;
	}
</style>
