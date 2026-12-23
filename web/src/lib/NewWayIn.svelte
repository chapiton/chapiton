<script lang="ts">
	import type { Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { challenge, type NewWayIn } from '#lib/api/account.ts';
	import { create, possible } from '#lib/passkeys.ts';
	import { text } from '#lib/text/account.ts';
	import Button from '#lib/ui/Button.svelte';
	import Field from '#lib/ui/Field.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import { Work } from '#lib/work.svelte.ts';

	interface Props {
		title: string;
		intro?: string;
		back?: string;
		logo?: boolean;
		name: string;
		nameHint?: string;
		/** The account exists: its name is not asked. */
		known?: boolean;
		/** Makes the account, and goes on. */
		enter: (name: string, way: NewWayIn) => Promise<unknown>;
		children?: Snippet;
	}

	/** A name, then a passkey or a password: for the first account and for an
	 * invitation. */
	let {
		title,
		intro,
		back,
		logo,
		name = $bindable(),
		nameHint,
		known = false,
		enter,
		children
	}: Props = $props();

	let password = $state('');
	const work = new Work();

	const choosesPassword = $derived(page.state.step === 'password' && Boolean(name.trim()));

	/** Two buttons send this form: the value says which one. */
	async function send(event: SubmitEvent) {
		event.preventDefault();
		if ((event.submitter as HTMLButtonElement | null)?.value === 'password') {
			await goto(page.url.pathname, { shallow: true, state: { step: 'password' } });
			return;
		}
		await finish(async () => {
			const passkey = await create(name.trim(), await challenge());
			await enter(name.trim(), { passkey });
		});
	}

	async function finish(action: () => Promise<unknown>) {
		await work.run(action, {
			name: ({ status, reason }) => status === 409 && !reason && text.nameTaken
		});
		// The name was typed one step before.
		if (work.wrong.name && choosesPassword) history.back();
	}
</script>

{#snippet askName()}
	{#if !known}
		<Field
			label={text.name}
			hint={nameHint}
			error={work.wrong.name}
			bind:value={name}
			required
			pattern=".*\S.*"
			maxlength={64}
			autocomplete="username"
			spellcheck="false"
		/>
	{/if}
{/snippet}

{#if possible && !choosesPassword}
	<Screen {title} {intro} {back} {logo}>
		{@render children?.()}
		<form onsubmit={send}>
			{@render askName()}
			<Problem text={work.problem} />
			<Button type="submit" icon="key" busy={work.busy}>{text.createPasskey}</Button>
			<p>{text.how}</p>
			<Button type="submit" kind="other" value="password">{text.choosePassword}</Button>
		</form>
	</Screen>
{:else}
	<Screen
		title={possible ? text.passwordTitle : title}
		intro={possible ? text.passwordFor(name.trim()) : intro}
		back={possible ? page.url.pathname : back}
		logo={!possible && logo}
	>
		{#if !possible}{@render children?.()}{/if}
		<form
			onsubmit={(event) => {
				event.preventDefault();
				finish(() => enter(name.trim(), { password }));
			}}
		>
			{#if possible || known}
				<!-- For the password manager of the browser. -->
				<input hidden autocomplete="username" value={name} readonly />
			{:else}
				{@render askName()}
			{/if}
			<Field
				label={text.password}
				hint={text.passwordHint}
				bind:value={password}
				type="password"
				required
				minlength={8}
				maxlength={128}
				autocomplete="new-password"
			/>
			<Problem text={work.problem} />
			<Button type="submit" busy={work.busy}>
				{known ? text.savePassword : text.createAccount}
			</Button>
		</form>
	</Screen>
{/if}

<style>
	p {
		color: var(--quiet);
	}
</style>
