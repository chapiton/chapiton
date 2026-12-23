<script lang="ts">
	import { onDestroy, type Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { challenge, type NewWayIn } from '#lib/api/account.ts';
	import { ApiError } from '#lib/api/client.ts';
	import { say } from '#lib/message.svelte.ts';
	import {
		create,
		forget,
		isRefused,
		possible,
		rename,
		UnusedPasskey,
		type NewPasskey
	} from '#lib/passkeys.ts';
	import { text } from '#lib/text/account.ts';
	import { text as common } from '#lib/text/common.ts';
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
		/** Makes the account, and goes on. Before it leaves for good without one, it
		 * calls `giveUp`, which returns what to say about the passkey, or nothing. */
		enter: (name: string, way: NewWayIn, giveUp: () => string) => Promise<unknown>;
		children?: Snippet;
	}

	interface Made {
		passkey: NewPasskey;
		handle: string;
		name: string;
		/** The server refused it with this name: it opens nothing yet. */
		waits: boolean;
		/** Sent, but nobody answered: the server may know it. */
		unsure: boolean;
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
	/** On this device already, but the account is not made. */
	let made: Made | undefined;

	const choosesPassword = $derived(page.state.step === 'password' && Boolean(name.trim()));

	/** Two buttons send this form: the value says which one. */
	async function send(event: SubmitEvent) {
		event.preventDefault();
		if ((event.submitter as HTMLButtonElement | null)?.value === 'password') {
			await goto(page.url.pathname, { state: { step: 'password' } });
			return;
		}
		await finish(() => withPasskey(name.trim()));
	}

	async function make(name: string): Promise<Made> {
		const given = await challenge();
		const passkey = await create(name, given);
		return { passkey, handle: given.handle, name, waits: false, unsure: false };
	}

	/** After a name that is taken, the same passkey goes with the next name. */
	async function withPasskey(name: string) {
		const isFirst = !made;
		const sent = (made ??= await make(name));
		sent.waits = false;
		try {
			await enter(name, { passkey: sent.passkey }, giveUp);
		} catch (error) {
			// What is not from the server may come after it made the account.
			if (error instanceof ApiError && isRefused(error)) sent.waits = true;
			else sent.unsure = true;
			if (!(error instanceof ApiError) || error.status !== 400) throw error;
			giveUp();
			if (isFirst) throw new UnusedPasskey();
			// It became too old while they looked for a name.
			return withPasskey(name);
		}
		if (made && made.name !== name) rename(made.handle, name);
	}

	async function withPassword(name: string) {
		await enter(name, { password }, giveUp);
		const left = giveUp();
		if (left) say(left);
	}

	function giveUp() {
		if (!made) return '';
		const { passkey, unsure } = made;
		made = undefined;
		if (unsure) return '';
		forget(passkey);
		return common.keyStays;
	}

	/** They go elsewhere instead of looking for another name. */
	onDestroy(() => {
		const left = made?.waits && giveUp();
		if (left) say(left);
	});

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
			<p>{text.how} {text.onlyHere(location.host)}</p>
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
				finish(() => withPassword(name.trim()));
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
