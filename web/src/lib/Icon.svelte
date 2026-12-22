<script lang="ts" module>
	const shapes = {
		home: 'M4 11.5 12 4l8 7.500V20h-5.500v-6h-5v6H4Z',
		books: 'M4 4h4.500v16H4ZM8.500 4H13v16H8.500ZM14.500 5.200l3.900-1L22 18.800l-3.900 1Z'
	};
	export type IconName = keyof typeof shapes;
</script>

<script lang="ts">
	let { name }: { name: IconName } = $props();
</script>

<svg viewBox="0 0 24 24" aria-hidden="true"><path d={shapes[name]} /></svg>

<style>
	svg {
		flex: none;
		inline-size: 1.5rem;
		block-size: 1.5rem;
		fill: none;
		stroke: currentColor;
		stroke-width: 2;
		stroke-linecap: round;
		stroke-linejoin: round;
	}
</style>
