<script lang="ts">
	import { goto, refreshAll } from '$app/navigation';
	import { acceptInvitation, type NewWayIn } from '#lib/api/account.ts';
	import { ApiError } from '#lib/api/client.ts';
	import { remember } from '#lib/known.ts';
	import NewWay from '#lib/NewWayIn.svelte';
	import { text } from '#lib/text/account.ts';
	import { text as common } from '#lib/text/common.ts';
	import Button from '#lib/ui/Button.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import type { PageProps } from './$types';
	import { forgetCode } from './code.ts';

	let { data }: PageProps = $props();

	const invitation = $derived(data.invitation);
	let name = $derived(data.invitation?.name ?? '');
	/** About a passkey that was made for a link that did not work any more. */
	let left = $state('');

	async function enter(name: string, way: NewWayIn, giveUp: () => string) {
		try {
			const { user } = await acceptInvitation(data.code, name, way);
			remember(user, 'passkey' in way ? { passkey: way.passkey.credential_id } : {});
			forgetCode();
			await goto('/');
		} catch (error) {
			// It was used, or became too old, while this page was open.
			if (!(error instanceof ApiError && error.status === 404)) throw error;
			left = giveUp();
			await refreshAll();
		}
	}
</script>

<!-- Another link in the same tab only changes what follows the "#". -->
<svelte:window onhashchange={() => location.reload()} />

{#snippet alreadyIn()}
	<!-- A new way in for the account that is open here changes nobody's place. -->
	{#if data.user && !(invitation?.account && invitation.name === data.user.name)}
		<div>
			<p>{text.alreadyIn(data.user.name)}</p>
			<Button kind="quiet" href="/">{common.goHome}</Button>
		</div>
	{/if}
{/snippet}

{#if !invitation}
	<Screen title={text.deadLink} intro={text.deadLinkIntro} logo>
		<!-- Or the answer was lost, and they try again. -->
		<p>{left || text.maybeAccepted}</p>
		<Button kind="other" href="/sign-in">{text.haveAccount}</Button>
	</Screen>
{:else if invitation.account}
	<NewWay
		title={text.welcomeBack(invitation.name)}
		intro={text.newWayIn(invitation.from)}
		logo
		known
		bind:name
		{enter}
	>
		{@render alreadyIn()}
		<p>{text.oldWaysEnd}</p>
	</NewWay>
{:else}
	<NewWay
		title={text.invited(invitation.from)}
		nameHint={text.theyWillSee(invitation.from)}
		logo
		bind:name
		{enter}
	>
		{@render alreadyIn()}
	</NewWay>
{/if}
