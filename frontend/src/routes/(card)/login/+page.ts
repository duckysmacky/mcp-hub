import { redirect } from '@sveltejs/kit';
import { api, failPage } from '#lib/api/client.ts';
import type { AuthConfig } from '#lib/api/types.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ url }) => {
	const config = await api.get<AuthConfig>('/auth/config').catch(failPage);
	if (config.needs_setup) {
		redirect(307, `/signup${url.search}`);
	}
	return { config };
};
