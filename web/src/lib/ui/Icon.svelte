<script lang="ts" module>
	const shapes = {
		home: 'M4 11.5 12 4.5l8 7V20h-5.5v-5.5h-5V20H4Z',
		books: 'M4 4.5h4.5V20H4ZM8.5 4.5H13V20H8.5ZM14.8 5.6l3.9-1L22 18.8l-3.9 1Z',
		ask: 'M12 6.5C9.5 4.7 6.5 4.3 3.5 4.8V18c3-.5 6-.1 8.5 1.7 2.5-1.8 5.5-2.2 8.5-1.7V4.8c-3-.5-6-.1-8.5 1.7ZM12 9.5v5.5M9.25 12.25h5.5',
		search: 'M4 10.5a6.5 6.5 0 1 0 13 0a6.5 6.5 0 1 0-13 0M15.5 15.5l5 5',
		left: 'm15 5-7 7 7 7',
		right: 'm9 5 7 7-7 7',
		person: 'M8 8a4 4 0 1 0 8 0a4 4 0 1 0-8 0M4.5 20.5c.8-4 3.7-6 7.5-6s6.7 2 7.5 6',
		plus: 'M12 5v14M5 12h14',
		link: 'M10 14a4.2 4.2 0 0 0 6 0l3-3a4.24 4.24 0 0 0-6-6l-1 1M14 10a4.2 4.2 0 0 0-6 0l-3 3a4.24 4.24 0 0 0 6 6l1-1',
		clock: 'M3.5 12a8.5 8.5 0 1 0 17 0a8.5 8.5 0 1 0-17 0M12 7v5.3l3.3 2',
		people:
			'M5 8.5a3.5 3.5 0 1 0 7 0a3.5 3.5 0 1 0-7 0M2 19.5c.7-3.5 3-5.2 6.5-5.2s5.8 1.7 6.5 5.2M15.5 5.3a3.5 3.5 0 0 1 0 6.4M18 14.9c2.2.7 3.5 2.2 4 4.6',
		eye: 'M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12ZM9.2 12a2.8 2.8 0 1 0 5.6 0a2.8 2.8 0 1 0-5.6 0',
		warning: 'M12 4 2.5 20h19ZM12 10v4.5M12 17.3h.01',
		key: 'M3.5 15.5a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0-9 0M11.3 12.2l8.2-8.2M15.5 8l3.2 3.2M18.2 5.3l2.3 2.3',
		lock: 'M5 11h14v9.5H5ZM8 11V8a4 4 0 0 1 8 0v3M12 14.8v2',
		device: 'M7 2.8h10v18.4H7ZM11 17.8h2',
		check: 'm4.5 12.5 5 5 10-11'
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
		inline-size: 1.625rem;
		block-size: 1.625rem;
		fill: none;
		stroke: currentColor;
		stroke-width: 2.4;
		stroke-linecap: round;
		stroke-linejoin: round;
	}
</style>
