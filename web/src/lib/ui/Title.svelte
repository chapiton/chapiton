<script lang="ts">
	import { app } from '#lib/text/common.ts';

	/** The title on the page and in the tab of the browser. Once in each page: a
	 * change of page is read out with it, and gives it the focus. */
	let { title }: { title: string } = $props();
</script>

<svelte:head>
	<title>{title} - {app}</title>
</svelte:head>

<h1 tabindex="-1">{title}</h1>
