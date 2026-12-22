<script lang="ts">
	import { page } from '$app/state';
	import { text } from '#lib/messages.ts';
</script>

<h1>{page.status === 404 ? text.notFound : text.failed}</h1>
<p><a href="/">{text.back}</a></p>

<style>
	p {
		margin-block-start: 1rem;
	}
</style>
