export const app = 'Chapiton';

// Every text of the page is here, in both languages. The type makes a missing
// translation a build error.
const fr = {
	navigation: 'Principal',
	home: 'Accueil',
	library: 'Bibliothèque',
	libraries: 'Bibliothèques',
	sort: 'Trier',
	byTitle: 'Par titre',
	recentlyAdded: 'Ajoutés récemment',
	recentlyAddedTo: (library: string) => `Ajoutés récemment, ${library}`,
	seeAll: 'Tout voir',
	noLibrary: 'Aucune bibliothèque pour le moment.',
	noBook: 'Aucun livre pour le moment.',
	loading: 'Chargement…',
	more: 'Afficher la suite',
	failed: 'Le serveur ne répond pas. Réessayez dans un instant.',
	notFound: 'Cette page n’existe pas.',
	back: 'Retour à l’accueil',
	books: (count: number) => `${count.toLocaleString('fr')} livre${count > 1 ? 's' : ''}`
};

const en: typeof fr = {
	navigation: 'Main',
	home: 'Home',
	library: 'Library',
	libraries: 'Libraries',
	sort: 'Sort',
	byTitle: 'By title',
	recentlyAdded: 'Recently added',
	recentlyAddedTo: (library: string) => `Recently added, ${library}`,
	seeAll: 'See all',
	noLibrary: 'No library yet.',
	noBook: 'No book yet.',
	loading: 'Loading…',
	more: 'Show more',
	failed: 'The server does not answer. Try again in a moment.',
	notFound: 'This page does not exist.',
	back: 'Back to the home page',
	books: (count: number) => `${count.toLocaleString('en')} book${count === 1 ? '' : 's'}`
};

export const language = navigator.language.startsWith('fr') ? 'fr' : 'en';
export const text = language === 'fr' ? fr : en;

export function duration(ms: number): string {
	const minutes = Math.round(ms / 60_000);
	if (minutes < 60) return `${minutes} min`;
	return `${Math.floor(minutes / 60)} h ${String(minutes % 60).padStart(2, '0')}`;
}
