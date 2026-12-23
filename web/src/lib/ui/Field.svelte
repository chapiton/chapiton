<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';
	import { text } from '#lib/text/common.ts';
	import Icon from './Icon.svelte';
	import Problem from './Problem.svelte';

	/** `required`, `minlength` and the like are checked when the form is sent, and
	 * said below the field: a form needs no code for them. */
	interface Props extends Omit<HTMLInputAttributes, 'value'> {
		label: string;
		value?: string;
		hint?: string;
		/** What the server refused. The field then gets the focus. */
		error?: string;
	}

	let {
		label,
		value = $bindable(''),
		hint,
		error = '',
		type = 'text',
		...rest
	}: Props = $props();

	const id = $props.id();
	let refused = $state('');
	let shown = $state(false);

	const problem = $derived(refused || error);

	function focusWhenWrong(input: HTMLInputElement) {
		if (error) input.focus();
	}

	function refuse(event: Event & { currentTarget: HTMLInputElement }) {
		// Its own bubble goes away before everybody has read it.
		event.preventDefault();
		const input = event.currentTarget;
		refused = input.validity.tooShort ? text.tooShort(input.minLength) : text.missing;
		if (input.form?.querySelector('input:invalid') === input) input.focus();
	}
</script>

<div class="field">
	<label for={id}>{label}</label>
	<div class={['box', { problem }]}>
		<input
			{...rest}
			{id}
			bind:value
			type={shown ? 'text' : type}
			aria-invalid={problem ? 'true' : undefined}
			aria-describedby="{id}-problem {id}-hint"
			oninvalid={refuse}
			oninput={() => (refused = '')}
			{@attach focusWhenWrong}
		/>
		{#if type === 'password'}
			<button type="button" onclick={() => (shown = !shown)}>
				<Icon name="eye" />{shown ? text.hide : text.show}
			</button>
		{/if}
	</div>
	<Problem id="{id}-problem" text={problem} />
	{#if hint}<p id="{id}-hint">{hint}</p>{/if}
</div>

<style>
	.field {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}

	label {
		font-size: 1.125rem;
		font-weight: 700;
	}

	/* With a very large text, the button goes below. */
	.box {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: end;
		box-sizing: border-box;
		min-block-size: 3.75rem;
		border: 3px solid var(--line);
		border-radius: 0.875rem;
		background: var(--raised);
	}

	.box.problem {
		border-color: var(--error);
	}

	/* The whole box shows the focus of the field, its button has its own. */
	.box:has(input:focus) {
		border-color: var(--focus);
		outline: 1px solid var(--focus);
	}

	input {
		flex: 1 1 6rem;
		min-inline-size: 0;
		min-block-size: 3.375rem;
		box-sizing: border-box;
		padding: 0 1rem;
		border: 0;
		border-radius: 0.6875rem;
		outline: 0;
		background: transparent;
		color: var(--ink);
		font: inherit;
		font-size: 1.1875rem;
	}

	button {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		min-block-size: 2.75rem;
		margin-inline-end: 0.25rem;
		padding: 0 0.75rem;
		border: 0;
		border-radius: 0.625rem;
		background: transparent;
		color: var(--ink);
		font: inherit;
		font-size: 1rem;
		font-weight: 700;
		cursor: pointer;
	}

	p {
		color: var(--quiet);
		font-size: 1rem;
		line-height: 1.35;
	}
</style>
