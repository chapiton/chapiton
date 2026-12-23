<script lang="ts">
	import { onDestroy } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { myChallenge, passkeys, prove, type User } from '#lib/api/account.ts';
	import { possible, use } from '#lib/passkeys.ts';
	import { proof } from '#lib/proof.svelte.ts';
	import { text } from '#lib/text/account.ts';
	import { text as common } from '#lib/text/common.ts';
	import Button from '#lib/ui/Button.svelte';
	import Dialog from '#lib/ui/Dialog.svelte';
	import Field from '#lib/ui/Field.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import { Work } from '#lib/work.svelte.ts';

	/** Before something that opens an account for good: whoever holds a device that
	 * was left open shows that it is theirs. */
	let { user }: { user: User } = $props();

	let password = $state('');
	const work = new Work();

	const answer = (given: boolean) => proof.answer?.(given);
	// Whoever goes elsewhere does not want it any more.
	beforeNavigate(() => answer(false));
	onDestroy(() => answer(false));

	/** Whether one of theirs opens this address. */
	async function hasPasskey() {
		if (!possible) return false;
		try {
			return (await passkeys()).some(({ origin }) => origin === location.origin);
		} catch {
			// The button will say what is wrong.
			return true;
		}
	}

	async function byPasskey() {
		const { challenge, exclude } = await myChallenge();
		// Only their own: the device may have those of other people.
		await prove({ passkey: await use(challenge, exclude) });
		answer(true);
	}

	async function byPassword() {
		await prove({ password });
		answer(true);
	}
</script>

{#await hasPasskey() then hasOne}
	<Dialog title={text.proof} onclose={() => answer(false)}>
		<p>{hasOne || user.has_password ? text.proofIntro : text.noProof}</p>
		{#if hasOne}
			<Button
				icon="key"
				kind={user.has_password ? 'other' : 'main'}
				busy={work.busy}
				onclick={() =>
					work.run(byPasskey, {
						passkey: ({ reason }) => reason === 'passkey' && text.proofRefused
					})}
			>
				{text.usePasskey}
			</Button>
		{/if}
		<Problem text={work.wrong.passkey ?? work.problem} />
		{#if user.has_password}
			<form
				onsubmit={work.submit(byPassword, {
					password: ({ status }) => status === 401 && text.proofWrong
				})}
			>
				<input hidden autocomplete="username" value={user.name} readonly />
				<Field
					label={text.password}
					error={work.wrong.password}
					bind:value={password}
					type="password"
					required
					autocomplete="current-password"
				/>
				<Button type="submit" busy={work.busy}>{text.goOn}</Button>
			</form>
		{/if}
		<Button kind="other" onclick={() => answer(false)}>{common.cancel}</Button>
	</Dialog>
{/await}
