<script lang="ts">
	import type { Item } from '#lib/api/library.ts';
	import Cover from '#lib/Cover.svelte';
	import { duration } from '#lib/text/library.ts';

	let { item }: { item: Item } = $props();
</script>

<article>
	<Cover {item} />
	<div>
		<strong>{item.title}</strong>
		{#if item.author}<span>{item.author}</span>{/if}
		{#if item.duration_ms > 0}<span>{duration(item.duration_ms)}</span>{/if}
	</div>
</article>

<style>
	article {
		display: flex;
		flex-direction: column;
		gap: 0.5625rem;
		min-inline-size: 0;
	}

	div {
		display: flex;
		flex-direction: column;
		font-size: 0.875rem;
		line-height: 1.35;
		color: var(--quiet);
	}

	/* Two lines: the end of a title is often what tells two volumes apart. */
	strong {
		display: -webkit-box;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		overflow: hidden;
		font-size: 0.9375rem;
		line-height: 1.3;
		color: var(--ink);
	}

	span {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
</style>
