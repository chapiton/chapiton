import { isRedirect } from '@sveltejs/kit';
import {
	addPasskey,
	myChallenge,
	passkeys,
	proofEnds,
	type Challenge,
	type User
} from '#lib/api/account.ts';
import { ApiError } from '#lib/api/client.ts';
import { device } from '#lib/device.ts';
import { remember } from '#lib/known.ts';
import { askForProof } from '#lib/proof.svelte.ts';

// What travels is base64url without padding.

export interface NewPasskey {
	credential_id: string;
	client_data: string;
	authenticator_data: string;
	public_key: string;
	algorithm: number;
	name: string;
}

export interface Assertion {
	credential_id: string;
	client_data: string;
	authenticator_data: string;
	signature: string;
}

/** Browsers only allow passkeys on a page that came through https, or from this
 * very machine, and that has a name: never on a bare address. */
export const possible =
	'PublicKeyCredential' in window && !/^([\d.]+|\[.*\])$/.test(location.hostname);

/** Whether this device itself can keep one: with a face, a fingerprint, a code. */
export const canMakeOne = async () =>
	possible && (await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable());

const encode = (bytes: ArrayBuffer) =>
	btoa(String.fromCharCode(...new Uint8Array(bytes)))
		.replaceAll('+', '-')
		.replaceAll('/', '_')
		.replaceAll('=', '');

const decode = (text: string) =>
	Uint8Array.from(atob(text.replaceAll('-', '+').replaceAll('_', '/')), (letter) =>
		letter.charCodeAt(0)
	);

const known = (id: string): PublicKeyCredentialDescriptor => ({
	type: 'public-key',
	id: decode(id)
});

// Both open a window of the system. `Work` says nothing when somebody closes it.

export async function create(
	person: string,
	{ challenge, handle, exclude = [] }: Challenge
): Promise<NewPasskey> {
	const made = (await navigator.credentials.create({
		publicKey: {
			challenge: decode(challenge),
			rp: { name: 'Chapiton' },
			user: { id: decode(handle), name: person, displayName: person },
			pubKeyCredParams: [-8, -7, -257].map((alg) => ({ type: 'public-key', alg })),
			excludeCredentials: exclude.map(known),
			authenticatorSelection: { residentKey: 'required', userVerification: 'required' }
		}
	})) as PublicKeyCredential;
	const response = made.response as AuthenticatorAttestationResponse;
	return {
		credential_id: encode(made.rawId),
		client_data: encode(response.clientDataJSON),
		authenticator_data: encode(response.getAuthenticatorData()),
		public_key: encode(response.getPublicKey()!),
		algorithm: response.getPublicKeyAlgorithm(),
		name: device
	};
}

/** With `ids`, only one of these passkeys. */
export async function use(challenge: string, ids: string[] = []): Promise<Assertion> {
	const used = (await navigator.credentials.get({
		publicKey: {
			challenge: decode(challenge),
			allowCredentials: ids.map(known),
			userVerification: 'required'
		}
	})) as PublicKeyCredential;
	const response = used.response as AuthenticatorAssertionResponse;
	return {
		credential_id: encode(used.rawId),
		client_data: encode(response.clientDataJSON),
		authenticator_data: encode(response.authenticatorData),
		signature: encode(response.signature)
	};
}

/** The device made it for nothing, and may keep it: see `failure`. */
export class UnusedPasskey extends Error {
	/** Of the server. */
	readonly reason: string;

	constructor(reason = '') {
		super('the server refused a new passkey');
		this.reason = reason;
	}
}

/** Whether the new passkey opens nothing, for sure. After a silence, or an error of its
 * own, the server may have it; `known` says that it has. Then it stays on the device. */
export const isRefused = (error: unknown) =>
	!(error instanceof ApiError) ||
	(error.status > 0 && error.status < 500 && error.reason !== 'known');

// Few browsers know these two. The others keep the passkey, with its first name.

/** Takes off the device a passkey that the server refused for good. */
export const forget = ({ credential_id }: NewPasskey) =>
	PublicKeyCredential.signalUnknownCredential?.({
		rpId: location.hostname,
		credentialId: credential_id
	}).catch(() => {});

export const rename = (handle: string, name: string) =>
	PublicKeyCredential.signalCurrentUserDetails?.({
		rpId: location.hostname,
		userId: handle,
		name,
		displayName: name
	}).catch(() => {});

/** The passkey that this device has for them opens this server at another address. */
export class PasskeyElsewhere extends Error {
	readonly addresses: string;

	constructor(addresses: string) {
		super('the passkey of this device is for another address');
		this.addresses = addresses;
	}
}

/** To the device, two ports of one host are the same place: it refuses a second passkey
 * there. To the server they are two addresses. */
async function lookElsewhere(refusal: unknown): Promise<never> {
	if (refusal instanceof DOMException && refusal.name === 'InvalidStateError') {
		const origins = new Set((await passkeys()).map(({ origin }) => origin));
		const sameHost = [...origins].filter((one) => new URL(one).hostname === location.hostname);
		if (sameHost.length > 0 && !origins.has(location.origin)) {
			throw new PasskeyElsewhere(sameHost.join(', '));
		}
	}
	throw refusal;
}

/** The server gives five minutes to make a passkey, and may want a proof after them. */
const TO_MAKE_ONE_MS = 5 * 60_000;

/** A new passkey on this device, for whoever is signed in. The proof comes first: the
 * device keeps the passkey even when the server refuses it. */
export async function addMine(user: User) {
	if ((await proofEnds()) < Date.now() + TO_MAKE_ONE_MS) await askForProof();
	const passkey = await create(user.name, await myChallenge()).catch(lookElsewhere);
	try {
		await addPasskey(passkey);
	} catch (error) {
		if (!isRefused(error)) throw error;
		forget(passkey);
		if (isRedirect(error)) throw error;
		throw new UnusedPasskey(error instanceof ApiError ? error.reason : '');
	}
	remember(user, { passkey: passkey.credential_id });
}
