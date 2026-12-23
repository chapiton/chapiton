<script lang="ts" module>
	// White text keeps a contrast of at least 4.5:1 on each of them.
	const tints = [
		'#1f6373',
		'#8a4042',
		'#6b5a4e',
		'#3f6b35',
		'#46536b',
		'#1d6b52',
		'#8c2f50',
		'#62488c',
		'#3a648a',
		'#855018'
	];
</script>

<script lang="ts">
	import type { Item } from '#lib/api/library.ts';

	let { item }: { item: Item } = $props();
</script>

<!-- Stands for a missing cover. The card repeats both texts below it. -->
<div class="cover" style:background={tints[item.id % tints.length]} aria-hidden="true">
	<strong>{item.title}</strong>
	<span>{item.author}</span>
</div>

<style>
	.cover {
		container-type: inline-size;
		box-sizing: border-box;
		aspect-ratio: 1;
		display: flex;
		flex-direction: column;
		justify-content: space-between;
		gap: 0.25rem;
		padding: 8%;
		border-radius: 0.375rem;
		overflow: hidden;
		color: #ffffff;
	}

	strong,
	span {
		display: -webkit-box;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}

	strong {
		-webkit-line-clamp: 4;
		line-clamp: 4;
		font-size: 14cqi;
		font-weight: 800;
		line-height: 1.1;
	}

	span {
		-webkit-line-clamp: 2;
		line-clamp: 2;
		font-size: max(0.75rem, 8cqi);
		font-weight: 600;
		line-height: 1.2;
	}
</style>
