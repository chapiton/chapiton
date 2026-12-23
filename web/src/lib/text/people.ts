import { inLanguage } from './language.ts';

export const text = inLanguage({
	fr: {
		settings: 'Réglages',
		people: 'Personnes',
		counts: (people: number, waiting: number) =>
			[
				`${people} personne${people > 1 ? 's' : ''}`,
				waiting > 0 && `${waiting} invitation${waiting > 1 ? 's' : ''}`
			]
				.filter(Boolean)
				.join(', '),
		administrator: 'Administrateur',
		you: 'Administrateur, vous',
		lastVisit: (day: string) => `Dernière visite ${day}`,
		noDevice: 'Aucun appareil connecté',
		closed: 'Compte fermé, ses positions sont gardées',

		invite: 'Inviter quelqu’un',
		theirName: 'Son nom',
		theirNameHint: 'Pour vous y retrouver. Cette personne pourra le changer.',
		createLink: 'Créer le lien',
		tooManyLinks:
			'Il y a déjà 200 invitations en attente. Annulez-en une dans « Personnes », puis réessayez.',
		linkReady: (name: string) => `Le lien pour ${name} est prêt`,
		linkText:
			'Envoyez-le à cette personne, et à personne d’autre. Elle choisira elle-même comment se connecter.',
		once: 'Il marche une seule fois, pendant 7 jours.',
		shownOnce: 'Vous ne le reverrez plus ici. Vous pourrez en faire un autre.',
		send: 'Envoyer le lien',
		message: 'Venez écouter mes livres avec Chapiton. Ouvrez ce lien :',
		copy: 'Copier le lien',
		copied: 'Lien copié',
		copyByHand: 'Votre navigateur ne copie pas à cette adresse. Le lien est choisi : copiez-le.',
		onlyHere:
			'Ce lien ne marchera que sur cet ordinateur. Pour inviter quelqu’un d’autre, ouvrez d’abord Chapiton à l’adresse que tout le monde utilise.',

		waiting: 'Invitations',
		daysLeft: (days: number) => `Marche encore ${days} jour${days > 1 ? 's' : ''}`,
		wayInFor: (name: string) => `Nouvel accès pour ${name}`,
		cancelled: 'Invitation annulée',

		lost: 'Ne peut plus entrer ?',
		lostText:
			'Téléphone perdu, mot de passe oublié : envoyez un nouveau lien. Ses livres et ses positions sont gardés.',
		oldWaysEnd:
			'Quand ce lien aura servi, ses anciennes clés d’accès et son ancien mot de passe ne marcheront plus, et ses autres appareils seront déconnectés.',
		newLink: 'Créer un nouveau lien',

		close: 'Fermer le compte',
		closeText:
			'Cette personne ne pourra plus entrer. Rien n’est effacé : vous pourrez rouvrir le compte.',
		isClosed: 'Compte fermé',
		isClosedText: 'Cette personne ne peut plus entrer. Ses livres et ses positions sont gardés.',
		reopen: 'Rouvrir le compte',
		reopened: 'Compte rouvert',
		remove: 'Supprimer le compte',
		removeTitle: (name: string) => `Supprimer le compte de ${name} ?`,
		removeText:
			'Ses positions dans les livres, son historique, ses signets et ses listes seront perdus. On ne peut pas revenir en arrière.',
		removeConfirm: 'Supprimer pour toujours',
		removed: 'Compte supprimé',
		yourself:
			'C’est votre compte. Vos clés d’accès, votre mot de passe et vos appareils sont dans « Ma connexion ».'
	},
	en: {
		settings: 'Settings',
		people: 'People',
		counts: (people, waiting) =>
			[
				`${people} ${people === 1 ? 'person' : 'people'}`,
				waiting > 0 && `${waiting} invitation${waiting === 1 ? '' : 's'}`
			]
				.filter(Boolean)
				.join(', '),
		administrator: 'Administrator',
		you: 'Administrator, you',
		lastVisit: (day) => `Last visit ${day}`,
		noDevice: 'No connected device',
		closed: 'Account closed, their positions are kept',

		invite: 'Invite somebody',
		theirName: 'Their name',
		theirNameHint: 'So that you know who it is. They can change it.',
		createLink: 'Create the link',
		tooManyLinks: '200 invitations are waiting already. Cancel one in “People”, then try again.',
		linkReady: (name) => `The link for ${name} is ready`,
		linkText: 'Send it to this person, and to nobody else. They will choose how they sign in.',
		once: 'It works once, for 7 days.',
		shownOnce: 'You will not see it here again. You can make another one.',
		send: 'Send the link',
		message: 'Come and listen to my books with Chapiton. Open this link:',
		copy: 'Copy the link',
		copied: 'Link copied',
		copyByHand: 'Your browser does not copy at this address. The link is selected: copy it.',
		onlyHere:
			'This link will only work on this computer. To invite somebody else, first open Chapiton at the address that everybody uses.',

		waiting: 'Invitations',
		daysLeft: (days) => `Works for ${days} more day${days === 1 ? '' : 's'}`,
		wayInFor: (name) => `New way in for ${name}`,
		cancelled: 'Invitation cancelled',

		lost: 'Cannot come in any more?',
		lostText:
			'A lost phone, a forgotten password: send a new link. Their books and their positions are kept.',
		oldWaysEnd:
			'Once this link is used, their old passkeys and their old password will not work any more, and their other devices will be signed out.',
		newLink: 'Create a new link',

		close: 'Close the account',
		closeText:
			'They will not be able to come in. Nothing is erased: you can open the account again.',
		isClosed: 'Account closed',
		isClosedText: 'They cannot come in. Their books and their positions are kept.',
		reopen: 'Open the account again',
		reopened: 'Account opened again',
		remove: 'Remove the account',
		removeTitle: (name) => `Remove the account of ${name}?`,
		removeText:
			'Their positions in the books, their history, their bookmarks and their lists will be lost. This cannot be undone.',
		removeConfirm: 'Remove for ever',
		removed: 'Account removed',
		yourself:
			'This is your account. Your passkeys, your password and your devices are in “My sign-in”.'
	}
});
