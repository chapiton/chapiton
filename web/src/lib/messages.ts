// Every text of the page is here, in both languages. The type makes a missing
// translation a build error.
const fr = {
	libraries: 'Bibliothèques',
	noLibrary: 'Aucune bibliothèque pour le moment.',
	noBook: 'Cette bibliothèque est vide.',
	more: 'Afficher la suite',
	loading: 'Chargement…',
	failed: 'Le serveur ne répond pas. Réessayez dans un instant.',
	notFound: 'Cette page n’existe pas.',
	back: 'Retour aux bibliothèques',
	books: (count: number) => `${count.toLocaleString('fr')} livre${count > 1 ? 's' : ''}`
};

const en: typeof fr = {
	libraries: 'Libraries',
	noLibrary: 'No library yet.',
	noBook: 'This library is empty.',
	more: 'Show more',
	loading: 'Loading…',
	failed: 'The server does not answer. Try again in a moment.',
	notFound: 'This page does not exist.',
	back: 'Back to the libraries',
	books: (count: number) => `${count.toLocaleString('en')} book${count === 1 ? '' : 's'}`
};

export const language = navigator.language.startsWith('fr') ? 'fr' : 'en';
export const text = language === 'fr' ? fr : en;

export function duration(ms: number): string {
	const minutes = Math.round(ms / 60_000);
	return `${Math.floor(minutes / 60)} h ${String(minutes % 60).padStart(2, '0')}`;
}
