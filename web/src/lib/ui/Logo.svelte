<!-- The python, in the colours of the theme. The same as static/favicon.svg. -->
<svg viewBox="7 14 86 74" aria-hidden="true">
	<g transform="translate(8 6.32) scale(0.84)">
		<path
			d="M27 23.4L30.7 23.75C36.5 24.7 39.5 29.5 41 37C37.5 35 34 34.9 29.3 34.65L27 34.4Z"
		/>
		<path
			class="body"
			d="M30 29.2C24 28.3 19 28.7 14 29.8Q8 31.2 8 37.5V69.5Q8 76.2 14.5 75.3C28 73.5 41 75 50 82C59 75 72 73.5 85.5 75.3Q92 76.2 92 69.5V37Q92 30.8 86 29.3C77 27 69 26.5 61 27.6"
		/>
		<path class="tongue" transform="translate(44.5 29)" d="M0 0H12.5V37L6.25 29L0 37Z" />
		<g transform="translate(61 27.6) rotate(172)">
			<path
				d="M-14 4.2C-9 6.5 -7.5 10.8 1.5 10.8C11 10.8 17.5 6.5 17.5 .5C17.5 -5 12 -9 4 -9.2C-3.5 -9.4 -8.5 -6.5 -14 -4.2Q-16 0 -14 4.2Z"
			/>
			<circle cx="7" cy="3" r="2.8" />
		</g>
	</g>
</svg>

<style>
	svg {
		display: block;
		flex: none;
		inline-size: var(--size, 2.875rem);
		fill: var(--ink);
	}

	.body {
		fill: none;
		stroke: var(--ink);
		stroke-width: 11;
		stroke-linejoin: round;
	}

	.tongue {
		fill: var(--flame);
	}

	circle {
		fill: var(--ground);
	}
</style>
