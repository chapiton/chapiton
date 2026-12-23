<script lang="ts">
	import { text as common } from '#lib/text/common.ts';
	import { text } from '#lib/text/people.ts';
	import Row from '#lib/ui/Row.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<Screen title={common.settings} back="/">
	<nav aria-label={common.settings}>
		<Row
			href="/settings/people"
			icon="people"
			title={text.people}
			text={text.counts(data.people, data.waiting)}
		/>
	</nav>
</Screen>
