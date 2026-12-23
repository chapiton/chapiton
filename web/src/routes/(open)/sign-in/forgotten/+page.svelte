<script lang="ts">
	import { goBack } from '#lib/back.ts';
	import { text } from '#lib/text/account.ts';
	import Button from '#lib/ui/Button.svelte';
	import Screen from '#lib/ui/Screen.svelte';
</script>

<Screen title={text.forgotten} intro={text.forgottenIntro} back="/sign-in">
	<div>
		<h2>{text.isItYou}</h2>
		<p>{text.isItYouText}</p>
		<code>
			docker compose exec chapiton /chapiton <span>reset-password</span>
			<span>{text.nameInCommand}</span>
		</code>
	</div>
	<Button onclick={() => goBack('/sign-in')}>{text.backToSignIn}</Button>
</Screen>

<style>
	div {
		display: flex;
		flex-direction: column;
		gap: 0.625rem;
		padding: 1.25rem;
		border: 2px solid var(--edge);
		border-radius: 1.125rem;
		background: var(--raised);
	}

	h2 {
		font-size: 1.125rem;
	}

	p {
		color: var(--quiet);
	}

	code {
		background: var(--ground);
	}
</style>
