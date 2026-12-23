import { inLanguage } from './language.ts';

export const text = inLanguage({
	fr: {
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
		books: (count: number) => `${count.toLocaleString('fr')} livre${count > 1 ? 's' : ''}`,
		found: (query: string) => `Résultats pour « ${query} »`,
		nothingFound: 'Aucun livre trouvé. Essayez avec un seul mot du titre, ou le nom de l’auteur.'
	},
	en: {
		libraries: 'Libraries',
		sort: 'Sort',
		byTitle: 'By title',
		recentlyAdded: 'Recently added',
		recentlyAddedTo: (library) => `Recently added, ${library}`,
		seeAll: 'See all',
		noLibrary: 'No library yet.',
		noBook: 'No book yet.',
		loading: 'Loading…',
		more: 'Show more',
		books: (count) => `${count.toLocaleString('en')} book${count === 1 ? '' : 's'}`,
		found: (query) => `Results for “${query}”`,
		nothingFound: 'No book found. Try with one word of the title, or the name of the author.'
	}
});

export function duration(ms: number): string {
	const minutes = Math.round(ms / 60_000);
	if (minutes < 60) return `${minutes} min`;
	return `${Math.floor(minutes / 60)} h ${String(minutes % 60).padStart(2, '0')}`;
}
