const agent = navigator.userAgent;

const machines: [RegExp, string][] = [
	[/iPhone/, 'iPhone'],
	[/iPad/, 'iPad'],
	[/Android/, 'Android'],
	[/Windows/, 'Windows'],
	[/CrOS/, 'Chromebook'],
	[/Macintosh/, navigator.maxTouchPoints > 1 ? 'iPad' : 'Mac'],
	[/Linux/, 'Linux']
];

/** What people read in the list of their devices and of their passkeys. */
export const device = machines.find(([sign]) => sign.test(agent))?.[1] ?? '';
