<script lang="ts">
	import { text } from '#lib/text/account.ts';
	import Screen from '#lib/ui/Screen.svelte';
</script>

<Screen title={text.earlierTitle} intro={text.earlierIntro} back="/setup">
	<section>
		<h2>{text.earlierNow}</h2>
		<p>{text.earlierNowText}</p>
		<code>
			docker compose stop chapiton<br />
			docker compose run --rm chapiton restore <span>backups/{text.earlierFile}</span><br />
			docker compose up -d
		</code>
	</section>
	<section>
		<h2>{text.earlierLater}</h2>
		<p>{text.earlierLaterText}</p>
	</section>
</Screen>
