import { inLanguage } from './language.ts';

export const text = inLanguage({
	fr: {
		name: 'Votre nom',
		password: 'Mot de passe',
		passwordHint: '8 caractères au moins. Une phrase est plus facile à retenir.',
		createPasskey: 'Créer une clé d’accès',
		how: 'Avec votre visage, votre empreinte ou le code de cet appareil. Rien à retenir.',
		onlyHere: (address: string) => `La clé marchera seulement à cette adresse : ${address}.`,
		choosePassword: 'Choisir un mot de passe',
		passwordTitle: 'Choisissez un mot de passe',
		passwordFor: (name: string) => `Pour le compte de ${name}.`,
		createAccount: 'Créer mon compte',
		savePassword: 'Enregistrer',

		// First start
		step: (step: number) => `Étape ${step} sur 2`,
		welcome: 'Bienvenue dans Chapiton',
		welcomeIntro:
			'Pour prouver que ce serveur est le vôtre, recopiez le code écrit dans son journal.',
		code: 'Code du journal',
		codeHint: 'Huit lettres ou chiffres. Avec Docker : docker compose logs chapiton',
		wrongCode:
			'Ce n’est pas le bon code. Prenez le dernier du journal : il change à chaque démarrage du serveur.',
		newAccount: 'Créez votre compte',
		newAccountIntro: 'Vous pourrez ensuite inviter vos proches.',
		alreadySetUp: 'Ce serveur a déjà un compte. Connectez-vous.',
		earlier: 'J’avais déjà un serveur Chapiton',
		earlierTitle: 'Retrouver votre ancien serveur',
		earlierIntro:
			'Vos comptes et vos positions sont dans ses sauvegardes. Il y a deux façons de les remettre.',
		earlierNow: 'Maintenant, sans créer de compte',
		earlierNowText:
			'Copiez une sauvegarde dans le dossier « backups » du serveur. Puis arrêtez-le, donnez-lui la sauvegarde et redémarrez-le. Avec Docker :',
		earlierFile: 'NOM-DE-LA-SAUVEGARDE.db',
		earlierLater: 'Plus tard, dans cette page',
		earlierLaterText:
			'Créez d’abord un compte, puis remettez la sauvegarde depuis les réglages du serveur. Les comptes de la sauvegarde prendront sa place.',

		// Sign in
		who: 'Qui écoute ?',
		whoPasskey: 'Touchez votre nom. Votre clé d’accès fait le reste.',
		whoPassword: 'Touchez votre nom.',
		somebodyElse: 'Quelqu’un d’autre',
		removeName: 'Enlever un nom',
		removeNameIntro:
			'Le nom part seulement de cet appareil. Le compte reste, avec ses livres et ses positions.',
		takeOff: 'Enlever',
		nameRemoved: (name: string) => `${name} n’est plus dans la liste de cet appareil`,
		done: 'Terminé',
		signIn: 'Se connecter',
		usePasskey: 'Utiliser ma clé d’accès',
		or: 'ou',
		wrongPassword:
			'Ce nom et ce mot de passe ne vont pas ensemble. Vérifiez les deux, puis réessayez.',
		refusedPasskey:
			'Chapiton ne connaît pas cette clé d’accès. Entrez avec votre mot de passe, ou demandez un nouveau lien à la personne qui s’occupe de Chapiton chez vous.',
		forgotten: 'Mot de passe oublié',
		forgottenIntro:
			'Demandez un nouveau lien à la personne qui s’occupe de Chapiton chez vous. Vos livres et vos positions sont gardés.',
		isItYou: 'C’est vous qui vous en occupez ?',
		isItYouText:
			'Tapez ceci sur le serveur, avec votre nom à la fin. Il affiche un nouveau mot de passe. Vos clés d’accès et l’ancien mot de passe ne marcheront plus.',
		nameInCommand: 'VOTRE-NOM',
		backToSignIn: 'Revenir à la connexion',

		// After a password
		nextTime: 'La prochaine fois, sans mot de passe ?',
		nextTimeIntro:
			'Créez une clé d’accès sur cet appareil. Vous ouvrirez Chapiton avec votre visage, votre empreinte ou le code de l’appareil.',
		later: 'Plus tard',
		passwordStays: 'Votre mot de passe marche toujours.',

		// Invitation
		invited: (from: string) => `${from} vous invite à écouter ses livres`,
		theyWillSee: (from: string) => `${from} le verra.`,
		nameTaken: 'Quelqu’un porte déjà ce nom ici. Ajoutez par exemple votre nom de famille.',
		welcomeBack: (name: string) => `Bon retour, ${name}`,
		newWayIn: (from: string) =>
			`${from} vous a préparé un nouvel accès. Vos livres et vos positions sont gardés.`,
		oldWaysEnd:
			'Vos anciennes clés d’accès et votre ancien mot de passe ne marcheront plus, et vos autres appareils seront déconnectés.',
		deadLink: 'Ce lien ne marche plus',
		deadLinkIntro:
			'Il a déjà servi, il a plus de 7 jours, ou il est incomplet. Demandez-en un nouveau à la personne qui vous l’a envoyé.',
		maybeAccepted: 'Si vous venez de l’accepter, votre compte existe déjà.',
		haveAccount: 'J’ai déjà un compte',
		alreadyIn: (name: string) =>
			`Cet appareil est connecté au compte de ${name}. Si vous continuez, il quittera ce compte.`,

		// My sign-in
		oneWayIn: 'Prévoyez un deuxième moyen d’entrer',
		oneWayInText:
			'Vous n’avez qu’une clé d’accès. Si vous la perdez, il faudra demander un nouveau lien. Choisissez aussi un mot de passe, ou ajoutez une clé sur un autre appareil.',
		oneWayInAlone:
			'Vous n’avez qu’une clé d’accès, et personne d’autre ne s’occupe de ce serveur. Si vous la perdez, personne ne pourra vous envoyer un nouveau lien. Choisissez aussi un mot de passe, ou ajoutez une clé sur un autre appareil.',
		passkeys: 'Vos clés d’accès',
		noPasskey: 'Vous n’en avez pas encore.',
		used: (day: string) => `Utilisée ${day}`,
		neverUsed: 'Pas encore utilisée',
		worksAt: (origin: string) => `Marche seulement à l’adresse ${origin}`,
		addPasskey: 'Ajouter une clé d’accès',
		needsHttps:
			'À cette adresse, votre navigateur ne permet pas les clés d’accès. Il faut une adresse qui commence par https et qui contient un nom, pas seulement des chiffres.',
		remove: 'Retirer',
		removeTitle: 'Retirer cette clé d’accès ?',
		removeText: (name: string) =>
			`La clé « ${name} » n’ouvrira plus Chapiton. Vos livres et vos positions sont gardés.`,
		removeConfirm: 'Retirer la clé',
		stillIn:
			'Vos appareils connectés le restent, même sans cette clé. Si vous en avez perdu un, déconnectez-le.',
		seeDevices: 'Voir mes appareils',
		lastWayIn:
			'C’est votre seul moyen d’entrer. Choisissez d’abord un mot de passe, ou ajoutez une autre clé d’accès.',
		passwordSet: 'Défini',
		passwordSetText: 'Marche aussi sans clé d’accès',
		passwordUnset: 'Pas de mot de passe',
		passwordUnsetText: 'Vous entrez avec votre clé d’accès',
		change: 'Changer',
		choose: 'Choisir',
		changeTitle: 'Changer de mot de passe',
		endsDevices: 'Vos autres appareils devront se connecter de nouveau.',
		endsInvitations:
			'Les invitations que vous avez envoyées et que personne n’a encore utilisées ne marcheront plus.',
		currentPassword: 'Mot de passe actuel',
		wrongCurrent: 'Ce n’est pas votre mot de passe actuel.',
		newPassword: 'Nouveau mot de passe',
		devices: 'Appareils connectés',
		thisDevice: 'Cet appareil',
		unnamed: 'Appareil sans nom',
		lastSeen: (day: string) => `Utilisé ${day}`,
		leave: 'Quitter',
		disconnect: 'Déconnecter',
		passkeyAdded: 'Clé d’accès ajoutée',
		passkeyRemoved: 'Clé d’accès retirée',
		passwordSaved: 'Mot de passe enregistré',
		disconnected: 'Appareil déconnecté',

		// Before something that matters
		proof: 'C’est bien vous ?',
		proofIntro:
			'Pour protéger votre compte, montrez encore une fois que c’est vous. La suite se fera toute seule.',
		proofWrong: 'Ce n’est pas votre mot de passe.',
		proofRefused: 'Cette clé d’accès n’est pas celle de votre compte. Essayez avec une autre.',
		noProof:
			'Il faut votre clé d’accès, et elle ne marche pas à cette adresse. Ouvrez Chapiton à l’adresse où vous l’avez créée, ou demandez un nouveau lien à la personne qui s’occupe de Chapiton chez vous.',
		goOn: 'Continuer'
	},
	en: {
		name: 'Your name',
		password: 'Password',
		passwordHint: 'At least 8 characters. A sentence is easier to remember.',
		createPasskey: 'Create a passkey',
		how: 'With your face, your fingerprint or the code of this device. Nothing to remember.',
		onlyHere: (address) => `The passkey will only work at this address: ${address}.`,
		choosePassword: 'Choose a password',
		passwordTitle: 'Choose a password',
		passwordFor: (name) => `For the account of ${name}.`,
		createAccount: 'Create my account',
		savePassword: 'Save',

		step: (step) => `Step ${step} of 2`,
		welcome: 'Welcome to Chapiton',
		welcomeIntro: 'To prove that this server is yours, copy the code written in its log.',
		code: 'Code from the log',
		codeHint: 'Eight letters or digits. With Docker: docker compose logs chapiton',
		wrongCode:
			'This is not the right code. Take the last one in the log: each start of the server makes a new one.',
		newAccount: 'Create your account',
		newAccountIntro: 'You can invite your family and friends afterwards.',
		alreadySetUp: 'This server already has an account. Sign in.',
		earlier: 'I already had a Chapiton server',
		earlierTitle: 'Bring back your earlier server',
		earlierIntro:
			'Your accounts and your positions are in its backups. There are two ways to bring them back.',
		earlierNow: 'Now, without an account',
		earlierNowText:
			'Copy a backup into the folder “backups” of the server. Then stop it, give it the backup and start it again. With Docker:',
		earlierFile: 'NAME-OF-THE-BACKUP.db',
		earlierLater: 'Later, in this page',
		earlierLaterText:
			'Create an account first, then restore the backup from the server settings. The accounts of the backup take its place.',

		who: 'Who is listening?',
		whoPasskey: 'Tap your name. Your passkey does the rest.',
		whoPassword: 'Tap your name.',
		somebodyElse: 'Somebody else',
		removeName: 'Remove a name',
		removeNameIntro:
			'The name only leaves this device. The account stays, with its books and its positions.',
		takeOff: 'Remove',
		nameRemoved: (name) => `${name} is not in the list of this device any more`,
		done: 'Done',
		signIn: 'Sign in',
		usePasskey: 'Use my passkey',
		or: 'or',
		wrongPassword: 'This name and this password do not go together. Check both, then try again.',
		refusedPasskey:
			'Chapiton does not know this passkey. Sign in with your password, or ask the person who looks after Chapiton for a new link.',
		forgotten: 'Forgotten password',
		forgottenIntro:
			'Ask the person who looks after Chapiton for a new link. Your books and your positions are kept.',
		isItYou: 'Do you look after it yourself?',
		isItYouText:
			'Type this on the server, with your name at the end. It shows a new password. Your passkeys and the old password will not work any more.',
		nameInCommand: 'YOUR-NAME',
		backToSignIn: 'Back to the sign-in',

		nextTime: 'Next time, without a password?',
		nextTimeIntro:
			'Create a passkey on this device. You will open Chapiton with your face, your fingerprint or the code of the device.',
		later: 'Later',
		passwordStays: 'Your password still works.',

		invited: (from) => `${from} invites you to listen to their books`,
		theyWillSee: (from) => `${from} will see it.`,
		nameTaken: 'Somebody already has this name here. Add your last name, for example.',
		welcomeBack: (name) => `Welcome back, ${name}`,
		newWayIn: (from) =>
			`${from} made a new way in for you. Your books and your positions are kept.`,
		oldWaysEnd:
			'Your old passkeys and your old password will not work any more, and your other devices will be signed out.',
		deadLink: 'This link does not work any more',
		deadLinkIntro:
			'It was already used, it is more than 7 days old, or a part of it is missing. Ask the person who sent it for a new one.',
		maybeAccepted: 'If you have just accepted it, your account already exists.',
		haveAccount: 'I already have an account',
		alreadyIn: (name) =>
			`This device is signed in to the account of ${name}. If you go on, it leaves this account.`,

		oneWayIn: 'Prepare a second way in',
		oneWayInText:
			'You have a single passkey. If you lose it, you will have to ask for a new link. Choose a password too, or add a passkey on another device.',
		oneWayInAlone:
			'You have a single passkey, and nobody else looks after this server. If you lose it, nobody will be able to send you a new link. Choose a password too, or add a passkey on another device.',
		passkeys: 'Your passkeys',
		noPasskey: 'You do not have one yet.',
		used: (day) => `Used ${day}`,
		neverUsed: 'Not used yet',
		worksAt: (origin) => `Only works at ${origin}`,
		addPasskey: 'Add a passkey',
		needsHttps:
			'At this address, your browser does not allow passkeys. They need an address that starts with https and has a name, not only digits.',
		remove: 'Remove',
		removeTitle: 'Remove this passkey?',
		removeText: (name) =>
			`The passkey “${name}” will not open Chapiton any more. Your books and your positions are kept.`,
		removeConfirm: 'Remove the passkey',
		stillIn:
			'Your connected devices stay connected, even without this passkey. If you lost one, disconnect it.',
		seeDevices: 'See my devices',
		lastWayIn: 'This is your only way in. Choose a password first, or add another passkey.',
		passwordSet: 'Set',
		passwordSetText: 'Also works without a passkey',
		passwordUnset: 'No password',
		passwordUnsetText: 'You come in with your passkey',
		change: 'Change',
		choose: 'Choose',
		changeTitle: 'Change your password',
		endsDevices: 'Your other devices will have to sign in again.',
		endsInvitations:
			'The invitations that you sent and that nobody used yet will not work any more.',
		currentPassword: 'Current password',
		wrongCurrent: 'This is not your current password.',
		newPassword: 'New password',
		devices: 'Connected devices',
		thisDevice: 'This device',
		unnamed: 'Device without a name',
		lastSeen: (day) => `Used ${day}`,
		leave: 'Leave',
		disconnect: 'Disconnect',
		passkeyAdded: 'Passkey added',
		passkeyRemoved: 'Passkey removed',
		passwordSaved: 'Password saved',
		disconnected: 'Device disconnected',

		proof: 'Is it really you?',
		proofIntro:
			'To protect your account, show once more that it is you. The rest will follow by itself.',
		proofWrong: 'This is not your password.',
		proofRefused: 'This passkey is not one of your account. Try another one.',
		noProof:
			'This needs your passkey, and it does not work at this address. Open Chapiton at the address where you made it, or ask the person who looks after Chapiton for a new link.',
		goOn: 'Continue'
	}
});
