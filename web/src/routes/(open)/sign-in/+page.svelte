<script lang="ts">
	import { tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { challenge, signIn, type User } from '#lib/api/account.ts';
	import { destination } from '#lib/back.ts';
	import { forget, known, remember, type Known } from '#lib/known.ts';
	import { say } from '#lib/message.svelte.ts';
	import { canMakeOne, possible, use } from '#lib/passkeys.ts';
	import { text } from '#lib/text/account.ts';
	import Button from '#lib/ui/Button.svelte';
	import Field from '#lib/ui/Field.svelte';
	import Icon from '#lib/ui/Icon.svelte';
	import Initial from '#lib/ui/Initial.svelte';
	import Problem from '#lib/ui/Problem.svelte';
	import Row from '#lib/ui/Row.svelte';
	import Screen from '#lib/ui/Screen.svelte';
	import { Work } from '#lib/work.svelte.ts';

	let people = $state.raw(known());
	const usesPasskeys = $derived(possible && people.some(({ passkey }) => passkey));
	const to = $derived(destination(page.url));

	let name = $state('');
	let password = $state('');
	const byPasskey = new Work();
	const byPassword = new Work();

	/** The way back from there does not lead here: it would only send them on again. */
	const enter = (address: string) => goto(address, { replace: true });

	/** With `id`, only this passkey. */
	const withPasskey = (id?: string) =>
		byPasskey.run(
			async () => {
				const passkey = await use((await challenge()).challenge, id ? [id] : []);
				const { user } = await signIn({ passkey });
				remember(user, { passkey: passkey.credential_id });
				await enter(to);
			},
			{ passkey: ({ reason }) => reason === 'passkey' && text.refusedPasskey }
		);

	/** Whatever goes wrong with their passkey, the other ways in come next. */
	async function choose(person?: Known) {
		name = person?.name ?? '';
		// What the one before them typed is not theirs to see.
		password = '';
		byPasskey.clear();
		byPassword.clear();
		if (possible && person?.passkey) {
			if (await withPasskey(person.passkey)) return;
			// It was removed: next time, the password comes at once.
			if (byPasskey.wrong.passkey) {
				remember(person, { passkey: undefined });
				people = known();
			}
		}
		await goto(page.url.href, { state: { step: 'form' } });
	}

	async function takeOff({ id, name }: Known) {
		forget(id);
		people = known();
		// The button is gone then.
		await tick();
		say(text.nameRemoved(name));
	}

	async function withPassword() {
		const { user } = await signIn({ name, password });
		remember(user);
		const next = (await offersPasskey(user)) ? `/passkey?${new URLSearchParams({ to })}` : to;
		await enter(next);
	}

	/** Once for each person on this device. */
	async function offersPasskey({ id }: User) {
		const person = known().find((person) => person.id === id);
		return !person?.asked && !person?.passkey && (await canMakeOne());
	}
</script>

{#if people.length > 0 && page.state.step === 'names'}
	<Screen title={text.removeName} intro={text.removeNameIntro}>
		<ul>
			{#each people as person (person.id)}
				<li>
					<Row title={person.name}>
						<Button kind="quiet" onclick={() => takeOff(person)}>
							{text.takeOff}<span class="unseen"> {person.name}</span>
						</Button>
					</Row>
				</li>
			{/each}
		</ul>
		<Button onclick={() => history.back()}>{text.done}</Button>
	</Screen>
{:else if people.length > 0 && page.state.step !== 'form'}
	<Screen title={text.who} intro={usesPasskeys ? text.whoPasskey : text.whoPassword} logo>
		<ul>
			{#each people as person (person.id)}
				<li>
					<button class="person" type="button" onclick={() => choose(person)}>
						<Initial name={person.name} />
						<span class="name">{person.name}</span>
						<Icon name="right" />
					</button>
				</li>
			{/each}
		</ul>
		<Button kind="quiet" onclick={() => choose()}>{text.somebodyElse}</Button>
		<Button kind="quiet" onclick={() => goto(page.url.href, { state: { step: 'names' } })}>
			{text.removeName}
		</Button>
	</Screen>
{:else}
	<Screen title={text.signIn} logo>
		{#if possible}
			<section>
				<Button icon="key" busy={byPasskey.busy} onclick={() => withPasskey()}>
					{text.usePasskey}
				</Button>
				<Problem text={byPasskey.wrong.passkey ?? byPasskey.problem} />
				<p>{text.how}</p>
			</section>
			<p class="or">{text.or}</p>
		{/if}
		<form
			onsubmit={byPassword.submit(withPassword, {
				password: ({ status }) => status === 401 && text.wrongPassword
			})}
		>
			<Field
				label={text.name}
				bind:value={name}
				required
				maxlength={64}
				autocomplete="username"
				spellcheck="false"
			/>
			<Field
				label={text.password}
				error={byPassword.wrong.password}
				bind:value={password}
				type="password"
				required
				autocomplete="current-password"
			/>
			<Problem text={byPassword.problem} />
			<Button type="submit" kind={possible ? 'other' : 'main'} busy={byPassword.busy}>
				{text.signIn}
			</Button>
		</form>
		<Button kind="quiet" href="/sign-in/forgotten">{text.forgotten}</Button>
	</Screen>
{/if}

<style>
	ul {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.person {
		display: flex;
		align-items: center;
		gap: 1rem;
		box-sizing: border-box;
		inline-size: 100%;
		min-block-size: 4.75rem;
		padding: 0.75rem 1.125rem;
		border: 2px solid var(--edge);
		border-radius: 1.125rem;
		background: var(--raised);
		color: var(--ink);
		font: inherit;
		font-size: 1.3125rem;
		font-weight: 700;
		text-align: start;
		cursor: pointer;
	}

	.person:hover {
		border-color: var(--line);
	}

	.name {
		flex: 1;
		min-inline-size: 0;
	}

	p {
		color: var(--quiet);
	}

	.or {
		display: flex;
		align-items: center;
		gap: 0.875rem;
	}

	.or::before,
	.or::after {
		content: '';
		flex: 1;
		block-size: 1px;
		background: var(--line);
	}
</style>
