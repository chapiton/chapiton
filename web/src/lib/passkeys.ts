import type { Challenge } from '#lib/api/account.ts';
import { device } from '#lib/device.ts';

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

/** With `id`, only this passkey. */
export async function use(challenge: string, id?: string): Promise<Assertion> {
	const used = (await navigator.credentials.get({
		publicKey: {
			challenge: decode(challenge),
			allowCredentials: id ? [known(id)] : [],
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
