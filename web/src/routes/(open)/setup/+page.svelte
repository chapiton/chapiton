<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { checkCode, setUp, type NewWayIn } from '#lib/api/account.ts';
	import { ApiError } from '#lib/api/client.ts';
	import { remember } from '#lib/known.ts';
	import { say } from '#lib/message.svelte.ts';
	import NewWay from '#lib/NewWayIn.svelte';
	import { text } from '#lib/text/account.ts';
	import Button from '#lib/ui/Button.svelte';
	import Field from '#lib/ui/Field.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import { Work } from '#lib/work.svelte.ts';

	let code = $state('');
	let name = $state('');
	const checking = new Work();

	async function next() {
		await checkCode(code);
		await goto('/setup', { state: { step: 'account' } });
	}

	async function enter(name: string, way: NewWayIn, giveUp: () => string) {
		try {
			const { user } = await setUp(code, name, way);
			remember(user, 'passkey' in way ? { passkey: way.passkey.credential_id } : {});
			await goto('/');
		} catch (error) {
			if (!(error instanceof ApiError)) throw error;
			if (error.reason === 'wrong_code') {
				// The server was started again since the first step.
				checking.wrong = { code: text.wrongCode };
				checking.problem = giveUp();
				await goto('/setup', { replace: true });
			} else if (error.status === 409) {
				// Somebody else was faster.
				const left = giveUp();
				await goto('/sign-in');
				say(`${text.alreadySetUp} ${left}`);
			} else throw error;
		}
	}
</script>

{#snippet step(number: number)}
	<p>{text.step(number)}</p>
{/snippet}

{#if page.state.step}
	<NewWay title={text.newAccount} intro={text.newAccountIntro} back="/setup" bind:name {enter}>
		{@render step(2)}
	</NewWay>
{:else}
	<Screen title={text.welcome} intro={text.welcomeIntro} logo>
		{@render step(1)}
		<form
			onsubmit={checking.submit(next, {
				code: ({ reason }) => reason === 'wrong_code' && text.wrongCode
			})}
		>
			<Field
				label={text.code}
				hint={text.codeHint}
				error={checking.wrong.code}
				bind:value={code}
				required
				autocomplete="off"
				autocapitalize="characters"
				spellcheck="false"
			/>
			<Problem text={checking.problem} />
			<Button type="submit" busy={checking.busy}>{text.goOn}</Button>
		</form>
		<Button kind="quiet" href="/setup/earlier">{text.earlier}</Button>
	</Screen>
{/if}

<style>
	p {
		color: var(--quiet);
		font-weight: 700;
	}
</style>
