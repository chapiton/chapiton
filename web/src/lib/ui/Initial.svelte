<script lang="ts">
	/** Stands for a person: their name is beside it. */
	let { name }: { name: string } = $props();
</script>

<span aria-hidden="true">{[...name][0]?.toUpperCase()}</span>

<style>
	span {
		flex: none;
		display: grid;
		place-items: center;
		inline-size: 2.875rem;
		block-size: 2.875rem;
		border-radius: 50%;
		background: var(--ink);
		color: var(--ground);
		font-size: 1.25rem;
		font-weight: 800;
	}
</style>
