import type { HandleClientError } from '@sveltejs/kit/hooks';
import { ApiError } from '#lib/api/client.ts';

/** Gives the error page the status that the server answered. */
export const handleError: HandleClientError = ({ kind, error }) => {
	if (kind !== 'unknown') return error;
	if (error instanceof ApiError) return { status: error.status || 503, message: error.error };
	console.error(error);
};
