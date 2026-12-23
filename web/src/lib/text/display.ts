import { inLanguage } from './language.ts';

export const text = inLanguage({
	fr: {
		size: 'Taille du texte',
		usual: 'Normale',
		large: 'Grande',
		largest: 'Très grande',
		colours: 'Couleurs',
		light: 'Clair',
		dark: 'Sombre',
		auto: 'Auto',
		simple: 'Affichage simple',
		simpleText: 'Un seul livre à l’écran et de très grands boutons.',
		contrast: 'Contraste renforcé',
		contrastText: 'Noir et blanc francs, contours visibles.',
		motion: 'Moins d’animations',
		motionText: 'Rien ne bouge tout seul.'
	},
	en: {
		size: 'Text size',
		usual: 'Usual',
		large: 'Large',
		largest: 'Very large',
		colours: 'Colours',
		light: 'Light',
		dark: 'Dark',
		auto: 'Auto',
		simple: 'Simple display',
		simpleText: 'One single book on the screen, and very large buttons.',
		contrast: 'Stronger contrast',
		contrastText: 'Plain black and white, visible outlines.',
		motion: 'Less motion',
		motionText: 'Nothing moves by itself.'
	}
});
