import { isRedirect } from '@sveltejs/kit';
import { ApiError } from '#lib/api/client.ts';
import { failure } from '#lib/text/common.ts';

/** For each field of a form, the sentence for the errors that it may cause. */
type Expected = Record<string, (error: ApiError) => string | false>;

/** Somebody who closes a window changed their mind: that is not an error. The
 * browser says the same for its window of the passkeys. */
const isClosedWindow = (error: unknown) =>
	error instanceof DOMException && ['AbortError', 'NotAllowedError'].includes(error.name);

/** What a button or a form does: once at a time, and with a sentence when it
 * did not work. */
export class Work {
	busy = $state(false);
	/** Goes in `Problem`. */
	problem = $state('');
	/** Goes in the `error` of the field that has this name. */
	wrong: Record<string, string | undefined> = $state({});

	/** Says whether the action went to its end. */
	async run(action: () => Promise<unknown>, expected: Expected = {}) {
		if (this.busy) return false;
		this.busy = true;
		this.clear();
		try {
			await action();
			return true;
		} catch (error) {
			// Not signed in any more: the layout goes there.
			if (isRedirect(error)) throw error;
			if (!isClosedWindow(error)) this.explain(error, expected);
			return false;
		} finally {
			this.busy = false;
		}
	}

	/** Takes back what the last run said. */
	clear() {
		this.problem = '';
		this.wrong = {};
	}

	/** The same as `run`, for the `onsubmit` of a form. */
	submit = (action: () => Promise<unknown>, expected?: Expected) => (event: SubmitEvent) => {
		event.preventDefault();
		return this.run(action, expected);
	};

	private explain(error: unknown, expected: Expected) {
		if (error instanceof ApiError) {
			for (const [field, say] of Object.entries(expected)) {
				const sentence = say(error);
				if (sentence) return void (this.wrong = { [field]: sentence });
			}
		}
		this.problem = failure(error);
	}
}
