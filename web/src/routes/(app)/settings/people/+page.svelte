<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { page } from '$app/state';
	import { cancelInvitation, invite, type Person } from '#lib/api/people.ts';
	import { say } from '#lib/message.svelte.ts';
	import { text as common } from '#lib/text/common.ts';
	import { day } from '#lib/text/language.ts';
	import { text } from '#lib/text/people.ts';
	import Button from '#lib/ui/Button.svelte';
	import Dialog from '#lib/ui/Dialog.svelte';
	import Field from '#lib/ui/Field.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Row from '#lib/ui/Row.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import { Work } from '#lib/work.svelte.ts';
	import type { PageProps } from './$types';
	import InvitationLink from './InvitationLink.svelte';

	const DAY_MS = 86_400_000;

	let { data }: PageProps = $props();

	let asking = $state(false);
	let name = $state('');
	let code = $state('');
	const making = new Work();
	const cancelling = new Work();

	function about({ id, role, disabled, last_seen_at }: Person) {
		if (disabled) return text.closed;
		if (id === data.user.id) return text.you;
		if (role === 'admin') return text.administrator;
		return last_seen_at ? text.lastVisit(day(last_seen_at)) : text.noDevice;
	}

	const daysLeft = (end: number) => text.daysLeft(Math.ceil((end - Date.now()) / DAY_MS));

	function ask() {
		name = '';
		making.clear();
		asking = true;
	}

	async function make() {
		({ code } = await invite({ name }));
		asking = false;
		await refreshAll();
		await goto('/settings/people', { state: { step: 'link' } });
	}

	const cancel = (id: number) =>
		cancelling.run(async () => {
			await cancelInvitation(id);
			await refreshAll();
			say(text.cancelled);
		});
</script>

{#if code && page.state.step === 'link'}
	<InvitationLink {name} {code} />
{:else}
	<Screen title={text.people} back="/settings" above={text.settings}>
		<Button icon="plus" onclick={ask}>{text.invite}</Button>
		<ul>
			{#each data.everybody as person (person.id)}
				<li>
					<Row href="/settings/people/{person.id}" title={person.name} text={about(person)} />
				</li>
			{/each}
		</ul>
		{#if data.waiting.length > 0}
			<section>
				<h2>{text.waiting}</h2>
				<Problem text={cancelling.problem} />
				{#each data.waiting as { id, name, user, expires_at } (id)}
					<Row
						icon="link"
						title={user ? text.wayInFor(name) : name}
						text={daysLeft(expires_at)}
					>
						<Button kind="quiet" onclick={() => cancel(id)}>
							{common.cancel}<span class="unseen"> {name}</span>
						</Button>
					</Row>
				{/each}
			</section>
		{/if}
	</Screen>
{/if}

{#if asking}
	<Dialog title={text.invite} onclose={() => (asking = false)}>
		<form
			onsubmit={making.submit(make, {
				link: ({ reason }) => reason === 'too_many' && text.tooManyLinks
			})}
		>
			<Field
				label={text.theirName}
				hint={text.theirNameHint}
				bind:value={name}
				required
				pattern=".*\S.*"
				maxlength={64}
				autocomplete="off"
			/>
			<Problem text={making.wrong.link ?? making.problem} />
			<Button type="submit" busy={making.busy}>{text.createLink}</Button>
			<Button kind="other" onclick={() => (asking = false)}>{common.cancel}</Button>
		</form>
	</Dialog>
{/if}

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
</style>
