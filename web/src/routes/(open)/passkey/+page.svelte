<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { destination } from '#lib/back.ts';
	import { remember } from '#lib/known.ts';
	import { addMine } from '#lib/passkeys.ts';
	import { text } from '#lib/text/account.ts';
	import Button from '#lib/ui/Button.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import { Work } from '#lib/work.svelte.ts';
	import type { PageProps } from './$types';

	/** After a password: offered once, never again after "Later". */
	let { data }: PageProps = $props();

	const work = new Work();

	const goOn = () => goto(destination(page.url), { replace: true });

	async function makeOne() {
		await addMine(data.user);
		await goOn();
	}

	async function later() {
		remember(data.user, { asked: true });
		await goOn();
	}
</script>

<Screen title={text.nextTime} intro={text.nextTimeIntro} logo>
	<Problem text={work.problem} />
	<Button icon="key" busy={work.busy} onclick={() => work.run(makeOne)}>
		{text.createPasskey}
	</Button>
	<p>{text.onlyHere(location.host)}</p>
	<Button kind="other" onclick={later}>{text.later}</Button>
	<p>{text.passwordStays}</p>
</Screen>

<style>
	p {
		color: var(--quiet);
	}
</style>
