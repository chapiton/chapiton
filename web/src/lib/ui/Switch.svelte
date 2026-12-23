<script lang="ts">
	/** Has an effect at once. */
	interface Props {
		label: string;
		hint: string;
		checked: boolean;
	}

	let { label, hint, checked = $bindable() }: Props = $props();

	const id = $props.id();
</script>

<div>
	<label for={id}>{label}</label>
	<p id="{id}-hint">{hint}</p>
	<input {id} type="checkbox" role="switch" bind:checked aria-describedby="{id}-hint" />
</div>

<style>
	div {
		position: relative;
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-content: center;
		align-items: center;
		column-gap: 1rem;
		min-block-size: 4rem;
	}

	label {
		font-size: 1.125rem;
		font-weight: 700;
		cursor: pointer;
	}

	/* The whole line can be pressed. */
	label::after {
		content: '';
		position: absolute;
		inset: 0;
	}

	p {
		color: var(--quiet);
		font-size: 1rem;
		line-height: 1.35;
	}

	input {
		position: relative;
		z-index: 1;
		grid-column: 2;
		grid-row: 1 / 3;
		appearance: none;
		box-sizing: border-box;
		inline-size: 4rem;
		block-size: 2.25rem;
		margin: 0;
		padding: 0.1875rem;
		border: 3px solid var(--line);
		border-radius: 1.125rem;
	}

	input::before {
		content: '';
		display: block;
		inline-size: 1.5rem;
		block-size: 1.5rem;
		border-radius: 50%;
		background: var(--quiet);
		transition: translate 0.15s;
	}

	input:checked {
		border-color: var(--ink);
		background: var(--ink);
	}

	input:checked::before {
		background: var(--ground);
		translate: 1.75rem;
	}

	/* The system chooses the colours, and only keeps its own. */
	@media (forced-colors: active) {
		input::before {
			background: CanvasText;
		}

		input:checked {
			background: Highlight;
		}

		input:checked::before {
			background: Canvas;
		}
	}
</style>
