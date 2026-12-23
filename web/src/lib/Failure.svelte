<script lang="ts">
	import { page } from '$app/state';
	import { text } from '#lib/text/common.ts';
	import Button from '#lib/ui/Button.svelte';
	import Screen from '#lib/ui/Screen.svelte';

	/** What is shown in place of a page. */
	const [title, intro] = $derived.by(() => {
		if (page.status === 404) return [text.notFoundTitle, text.notFound];
		if (page.status === 403) return [text.notAllowedTitle, text.notAllowed];
		if (page.status >= 502) return [text.noAnswerTitle, text.noAnswerLong];
		return [text.brokenTitle, page.status === 429 ? text.tooMany : text.broken];
	});
</script>

<Screen {title} {intro} logo={!page.data.user}>
	{#if page.status >= 429}
		<Button onclick={() => location.reload()}>{text.tryAgain}</Button>
	{:else}
		<Button href="/">{text.goHome}</Button>
	{/if}
</Screen>
