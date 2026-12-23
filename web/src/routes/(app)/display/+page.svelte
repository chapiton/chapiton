<script lang="ts">
	import { choose, display, type Display } from '#lib/display.svelte.ts';
	import { text as common } from '#lib/text/common.ts';
	import { text } from '#lib/text/display.ts';
	import Choice from '#lib/ui/Choice.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import Switch from '#lib/ui/Switch.svelte';

	const sizes: { value: Display['text']; name: string }[] = [
		{ value: 'usual', name: text.usual },
		{ value: 'large', name: text.large },
		{ value: 'largest', name: text.largest }
	];
	const colours: { value: Display['colours']; name: string }[] = [
		{ value: 'light', name: text.light },
		{ value: 'dark', name: text.dark },
		{ value: 'auto', name: text.auto }
	];
</script>

<Screen title={common.display} back="/">
	<Choice
		label={text.size}
		options={sizes}
		bind:value={() => display.text, (text) => choose({ text })}
	>
		{#snippet option({ value })}<span class={value}>Aa</span>{/snippet}
	</Choice>
	<Choice
		label={text.colours}
		options={colours}
		bind:value={() => display.colours, (colours) => choose({ colours })}
	/>
	<div>
		<Switch
			label={text.simple}
			hint={text.simpleText}
			bind:checked={
				() => display.simple === 'yes', (on) => choose({ simple: on ? 'yes' : 'no' })
			}
		/>
		<Switch
			label={text.contrast}
			hint={text.contrastText}
			bind:checked={
				() => display.contrast === 'more', (on) => choose({ contrast: on ? 'more' : 'usual' })
			}
		/>
		<Switch
			label={text.motion}
			hint={text.motionText}
			bind:checked={
				() => display.motion === 'less', (on) => choose({ motion: on ? 'less' : 'usual' })
			}
		/>
	</div>
</Screen>

<style>
	div {
		display: flex;
		flex-direction: column;
		gap: 0.875rem;
	}

	.large {
		font-size: 1.375rem;
	}

	.largest {
		font-size: 1.6875rem;
	}
</style>
