<script lang="ts">
	import { changePassword, type User } from '#lib/api/account.ts';
	import { text } from '#lib/text/account.ts';
	import { text as common } from '#lib/text/common.ts';
	import Button from '#lib/ui/Button.svelte';
	import Dialog from '#lib/ui/Dialog.svelte';
	import Field from '#lib/ui/Field.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import { Work } from '#lib/work.svelte.ts';

	interface Props {
		user: User;
		/** Whether a new password signs other devices out, and closes invitations. */
		endsDevices: boolean;
		endsInvitations: boolean;
		onclose: () => void;
		onchanged: () => Promise<unknown>;
	}

	let { user, endsDevices, endsInvitations, onclose, onchanged }: Props = $props();

	let current = $state('');
	let password = $state('');
	const work = new Work();

	async function save() {
		await changePassword({ current: user.has_password ? current : undefined, new: password });
		await onchanged();
	}
</script>

<Dialog title={user.has_password ? text.changeTitle : text.passwordTitle} {onclose}>
	<!-- A first password closes nothing. -->
	{#if user.has_password && endsDevices}<p>{text.endsDevices}</p>{/if}
	{#if user.has_password && endsInvitations}<p>{text.endsInvitations}</p>{/if}
	<form
		onsubmit={work.submit(save, {
			current: ({ status }) => status === 401 && text.wrongCurrent
		})}
	>
		<input hidden autocomplete="username" value={user.name} readonly />
		{#if user.has_password}
			<Field
				label={text.currentPassword}
				error={work.wrong.current}
				bind:value={current}
				type="password"
				required
				autocomplete="current-password"
			/>
		{/if}
		<Field
			label={text.newPassword}
			hint={text.passwordHint}
			bind:value={password}
			type="password"
			required
			minlength={8}
			maxlength={128}
			autocomplete="new-password"
		/>
		<Problem text={work.problem} />
		<Button type="submit" busy={work.busy}>{text.savePassword}</Button>
		<Button kind="other" onclick={onclose}>{common.cancel}</Button>
	</form>
</Dialog>
