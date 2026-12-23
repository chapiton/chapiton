import { me } from '#lib/api/account.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch }) => ({ user: await me(fetch) });
