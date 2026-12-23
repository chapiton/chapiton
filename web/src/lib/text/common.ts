import { ApiError } from '#lib/api/client.ts';
import { PasskeyElsewhere, UnusedPasskey } from '#lib/passkeys.ts';
import { inLanguage } from './language.ts';

export const app = 'Chapiton';

/** What every part of the page says. */
export const text = inLanguage({
	fr: {
		navigation: 'Principal',
		home: 'Accueil',
		library: 'Bibliothèque',
		requests: 'Demandes',
		requestsLater: 'Vous pourrez bientôt demander un livre ici.',
		search: 'Chercher un livre',

		account: (name: string) => `${name}, mon compte`,
		display: 'Affichage',
		mySignIn: 'Ma connexion',
		settings: 'Réglages du serveur',
		signOut: 'Se déconnecter',

		back: 'Retour',
		cancel: 'Annuler',
		goHome: 'Aller à l’accueil',
		tryAgain: 'Réessayer',

		show: 'Afficher',
		hide: 'Cacher',
		missing: 'Remplissez ce champ.',
		tooShort: (least: number) => `Il faut ${least} caractères au moins.`,

		noAnswer: 'Chapiton ne répond pas. Vérifiez votre connexion, puis réessayez.',
		maybeDone:
			'Chapiton ne répond pas. C’est peut-être fait quand même : rechargez la page pour le voir avant de recommencer.',
		tooMany: 'Trop d’essais. Attendez une minute, puis réessayez.',
		notAllowed: 'Seule la personne qui s’occupe de Chapiton peut faire cela.',
		gone: 'Ceci n’existe plus. Revenez en arrière, puis réessayez.',
		diskFull:
			'Le disque du serveur est plein. Prévenez la personne qui s’occupe de Chapiton chez vous.',
		broken: 'Cela n’a pas marché. Réessayez dans un instant.',
		hasPasskey: 'Cet appareil a déjà une clé d’accès pour vous. Il n’y a rien à faire.',
		keyIsElsewhere: (addresses: string) =>
			`La clé d’accès de cet appareil a été faite pour une autre adresse : ${addresses}. Entrez à cette adresse, ou ici avec un mot de passe.`,
		tooManyKeys: 'Vous avez déjà 20 clés d’accès. Retirez-en une, puis réessayez.',
		keyIsKnown: 'Cette clé d’accès ouvre déjà un compte. Vous pouvez entrer avec elle.',
		keyStays:
			'La clé d’accès que vous venez de créer n’ouvre rien. Si elle est restée dans les mots de passe de cet appareil, vous pouvez l’y supprimer.',

		notFoundTitle: 'Cette page n’existe pas',
		notFound: 'Le lien est peut-être ancien, ou mal recopié.',
		noAnswerTitle: 'Chapiton ne répond pas',
		noAnswerLong:
			'Vérifiez votre connexion, puis réessayez. Si cela continue, prévenez la personne qui s’occupe de Chapiton chez vous.',
		notAllowedTitle: 'Cette page n’est pas pour vous',
		brokenTitle: 'Cela n’a pas marché'
	},
	en: {
		navigation: 'Main',
		home: 'Home',
		library: 'Library',
		requests: 'Requests',
		requestsLater: 'Soon you will be able to ask for a book here.',
		search: 'Find a book',

		account: (name) => `${name}, my account`,
		display: 'Display',
		mySignIn: 'My sign-in',
		settings: 'Server settings',
		signOut: 'Sign out',

		back: 'Back',
		cancel: 'Cancel',
		goHome: 'Go to the home page',
		tryAgain: 'Try again',

		show: 'Show',
		hide: 'Hide',
		missing: 'Fill in this field.',
		tooShort: (least) => `At least ${least} characters are needed.`,

		noAnswer: 'Chapiton does not answer. Check your connection, then try again.',
		maybeDone:
			'Chapiton does not answer. It may have been done all the same: load the page again to see it before you start over.',
		tooMany: 'Too many tries. Wait a minute, then try again.',
		notAllowed: 'Only the person who looks after Chapiton can do this.',
		gone: 'This is not here any more. Go back, then try again.',
		diskFull: 'The disk of the server is full. Tell the person who looks after Chapiton.',
		broken: 'This did not work. Try again in a moment.',
		hasPasskey: 'This device already has a passkey for you. There is nothing to do.',
		keyIsElsewhere: (addresses) =>
			`The passkey of this device was made for another address: ${addresses}. Sign in at this address, or here with a password.`,
		tooManyKeys: 'You already have 20 passkeys. Remove one, then try again.',
		keyIsKnown: 'This passkey already opens an account. You can sign in with it.',
		keyStays:
			'The passkey that you just made opens nothing. If it is still in the passwords of this device, you can remove it there.',

		notFoundTitle: 'This page does not exist',
		notFound: 'The link may be old, or badly copied.',
		noAnswerTitle: 'Chapiton does not answer',
		noAnswerLong:
			'Check your connection, then try again. If it goes on, tell the person who looks after Chapiton.',
		notAllowedTitle: 'This page is not for you',
		brokenTitle: 'This did not work'
	}
});

/** The sentence for an error that the caller did not expect. */
export function failure(error: unknown): string {
	if (error instanceof DOMException && error.name === 'InvalidStateError') return text.hasPasskey;
	if (error instanceof PasskeyElsewhere) return text.keyIsElsewhere(error.addresses);
	if (error instanceof UnusedPasskey) {
		const why = error.reason === 'too_many' ? text.tooManyKeys : text.broken;
		return `${why} ${text.keyStays}`;
	}
	if (!(error instanceof ApiError)) {
		console.error(error);
		return text.broken;
	}
	if (error.reason === 'known') return text.keyIsKnown;
	switch (error.status) {
		case 0:
			return error.reason === 'maybe_done' ? text.maybeDone : text.noAnswer;
		case 403:
			return text.notAllowed;
		case 404:
			return text.gone;
		case 429:
			return text.tooMany;
		case 507:
			return text.diskFull;
		default:
			return text.broken;
	}
}
