<script lang="ts">
	import { tick } from 'svelte';
	import { say } from '#lib/message.svelte.ts';
	import { text } from '#lib/text/people.ts';
	import Button from '#lib/ui/Button.svelte';
	import Icon from '#lib/ui/Icon.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Screen from '#lib/ui/Screen.svelte';

	/** The server does not know this link any more: this is the only time that it
	 * is shown. */
	let { name, code }: { name: string; code: string } = $props();

	const link = $derived(`${location.origin}/invitation#${code}`);
	const onlyHere = ['localhost', '127.0.0.1', '[::1]'].includes(location.hostname);
	let block: HTMLElement;
	let problem = $state('');

	async function copy() {
		problem = '';
		// Gone first: the same sentence is only read again when it comes back.
		await tick();
		getSelection()?.selectAllChildren(block);
		try {
			// Browsers only have it through https. The other way is old, and works.
			await navigator.clipboard.writeText(link);
		} catch {
			if (!document.execCommand('copy')) return void (problem = text.copyByHand);
		}
		say(text.copied);
	}

	// Whoever closes the window of the system changed their mind.
	const send = () => navigator.share({ text: text.message, url: link }).catch(() => {});
</script>

<Screen
	title={text.linkReady(name)}
	intro={text.linkText}
	back="/settings/people"
	above={text.people}
>
	{#if onlyHere}<Problem text={text.onlyHere} />{/if}
	<p class="link" bind:this={block}>{link}</p>
	<Problem text={problem} />
	{#if 'share' in navigator}
		<Button icon="link" onclick={send}>{text.send}</Button>
		<Button kind="other" onclick={copy}>{text.copy}</Button>
	{:else}
		<Button icon="link" onclick={copy}>{text.copy}</Button>
	{/if}
	<ul>
		<li><Icon name="clock" />{text.once}</li>
		<li><Icon name="eye" />{text.shownOnce}</li>
	</ul>
</Screen>

<style>
	.link {
		padding: 1.125rem;
		border: 2px solid var(--edge);
		border-radius: 1.125rem;
		background: var(--raised);
		font-size: 1.125rem;
		font-weight: 600;
		overflow-wrap: anywhere;
		text-wrap: wrap;
		user-select: all;
	}

	ul {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		margin: 0;
		padding: 0;
		color: var(--quiet);
		list-style: none;
	}

	li {
		display: flex;
		gap: 0.625rem;
	}
</style>
