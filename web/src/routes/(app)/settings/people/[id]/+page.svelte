<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { page } from '$app/state';
	import { invite, removePerson, setDisabled } from '#lib/api/people.ts';
	import { say } from '#lib/message.svelte.ts';
	import { text as common } from '#lib/text/common.ts';
	import { text } from '#lib/text/people.ts';
	import Button from '#lib/ui/Button.svelte';
	import Dialog from '#lib/ui/Dialog.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import { Work } from '#lib/work.svelte.ts';
	import InvitationLink from '../InvitationLink.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const person = $derived(data.person);
	const work = new Work();
	let code = $state('');
	let removing = $state(false);

	const makeLink = () =>
		work.run(
			async () => {
				({ code } = await invite({ user: person.id }));
				await goto(page.url.href, { state: { step: 'link' } });
			},
			{ link: ({ reason }) => reason === 'too_many' && text.tooManyLinks }
		);

	const setClosed = (closed: boolean) =>
		work.run(async () => {
			await setDisabled(person.id, closed);
			await refreshAll();
			say(closed ? text.isClosed : text.reopened);
		});

	function remove() {
		removing = false;
		return work.run(async () => {
			await removePerson(person.id);
			await goto('/settings/people', { replace: true });
			say(text.removed);
		});
	}
</script>

{#if code && page.state.step === 'link'}
	<InvitationLink name={person.name} {code} />
{:else}
	<Screen title={person.name} back="/settings/people" above={text.people}>
		<Problem text={work.wrong.link ?? work.problem} />
		{#if person.id === data.user.id}
			<p>{text.yourself}</p>
			<Button kind="other" href="/account">{common.mySignIn}</Button>
		{:else if person.disabled}
			<section>
				<h2>{text.isClosed}</h2>
				<p>{text.isClosedText}</p>
				<Button busy={work.busy} onclick={() => setClosed(false)}>{text.reopen}</Button>
			</section>
			<section>
				<h2>{text.remove}</h2>
				<p>{text.removeText}</p>
				<Button kind="other" onclick={() => (removing = true)}>{text.remove}</Button>
			</section>
		{:else}
			<section>
				<h2>{text.lost}</h2>
				<p>{text.lostText}</p>
				<p>{text.oldWaysEnd}</p>
				<Button busy={work.busy} onclick={makeLink}>{text.newLink}</Button>
			</section>
			<section>
				<h2>{text.close}</h2>
				<p>{text.closeText}</p>
				<Button kind="other" busy={work.busy} onclick={() => setClosed(true)}>
					{text.close}
				</Button>
			</section>
		{/if}
	</Screen>
{/if}

{#if removing}
	<Dialog title={text.removeTitle(person.name)} onclose={() => (removing = false)}>
		<p>{text.removeText}</p>
		<Button onclick={remove}>{text.removeConfirm}</Button>
		<Button kind="other" onclick={() => (removing = false)}>{common.cancel}</Button>
	</Dialog>
{/if}

<style>
	p {
		margin-block-end: 0.5rem;
		color: var(--quiet);
	}
</style>
