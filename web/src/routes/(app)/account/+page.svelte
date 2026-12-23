<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import {
		addPasskey,
		endSession,
		myChallenge,
		removePasskey,
		type Passkey
	} from '#lib/api/account.ts';
	import { remember } from '#lib/known.ts';
	import { leave } from '#lib/leave.ts';
	import { say } from '#lib/message.svelte.ts';
	import { create, possible } from '#lib/passkeys.ts';
	import { text } from '#lib/text/account.ts';
	import { text as common } from '#lib/text/common.ts';
	import { day } from '#lib/text/language.ts';
	import Button from '#lib/ui/Button.svelte';
	import Dialog from '#lib/ui/Dialog.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Row from '#lib/ui/Row.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import { Work } from '#lib/work.svelte.ts';
	import type { PageProps } from './$types';
	import Password from './Password.svelte';

	let { data }: PageProps = $props();

	const work = new Work();
	/** The passkey to remove, once the person has said yes. */
	let removing = $state<Passkey>();
	let changing = $state(false);

	async function done(message: string) {
		await refreshAll();
		say(message);
	}

	async function add() {
		const passkey = await create(data.user.name, await myChallenge());
		await addPasskey(passkey);
		remember(data.user, { passkey: passkey.credential_id });
		await done(text.passkeyAdded);
	}

	function remove() {
		const { id } = removing!;
		removing = undefined;
		return work.run(
			async () => {
				await removePasskey(id);
				await done(text.passkeyRemoved);
			},
			{ passkey: ({ reason }) => reason === 'last_way_in' && text.lastWayIn }
		);
	}

	const disconnect = (id: number) =>
		work.run(async () => {
			await endSession(id);
			await done(text.disconnected);
		});
</script>

<Screen title={common.mySignIn} back="/">
	<Problem text={work.wrong.passkey ?? work.problem} />
	<section>
		<h2>{text.passkeys}</h2>
		{#each data.keys as key (key.id)}
			<Row
				icon="key"
				title={key.name || text.unnamed}
				text={key.origin !== location.origin
					? text.worksAt(key.origin)
					: key.last_used_at
						? text.used(day(key.last_used_at))
						: text.neverUsed}
			>
				<Button kind="quiet" onclick={() => (removing = key)}>
					{text.remove}<span class="unseen"> {key.name}</span>
				</Button>
			</Row>
		{:else}
			{#if possible}<p>{text.noPasskey}</p>{/if}
		{/each}
		{#if possible}
			<Button kind="other" icon="key" busy={work.busy} onclick={() => work.run(add)}>
				{text.addPasskey}
			</Button>
		{:else}
			<p>{text.needsHttps}</p>
		{/if}
	</section>
	<section>
		<h2>{text.password}</h2>
		<Row
			icon="lock"
			title={data.user.has_password ? text.passwordSet : text.passwordUnset}
			text={data.user.has_password ? text.passwordSetText : text.passwordUnsetText}
		>
			<Button kind="quiet" onclick={() => (changing = true)}>
				{data.user.has_password ? text.change : text.choose}
			</Button>
		</Row>
	</section>
	<section>
		<h2>{text.devices}</h2>
		{#each data.devices as { id, device, current, last_seen_at } (id)}
			<Row
				icon="device"
				title={current ? text.thisDevice : device || text.unnamed}
				text={current ? device : text.lastSeen(day(last_seen_at))}
			>
				{#if current}
					<Button kind="quiet" onclick={() => work.run(leave)}>{text.leave}</Button>
				{:else}
					<Button kind="quiet" onclick={() => disconnect(id)}>
						{text.disconnect}<span class="unseen"> {device}</span>
					</Button>
				{/if}
			</Row>
		{/each}
	</section>
</Screen>

{#if removing}
	<Dialog title={text.removeTitle} onclose={() => (removing = undefined)}>
		<p>{text.removeText(removing.name || text.unnamed)}</p>
		<Button onclick={remove}>{text.removeConfirm}</Button>
		<Button kind="other" onclick={() => (removing = undefined)}>{common.cancel}</Button>
	</Dialog>
{/if}
{#if changing}
	<Password
		user={data.user}
		endsDevices={data.devices.length > 1}
		endsInvitations={data.invitations.length > 0}
		onclose={() => (changing = false)}
		onchanged={() => {
			changing = false;
			return done(text.passwordSaved);
		}}
	/>
{/if}

<style>
	section p {
		color: var(--quiet);
	}
</style>
