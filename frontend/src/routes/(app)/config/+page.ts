import { redirect } from '@sveltejs/kit';
import { api, failPage } from '#lib/api/client.ts';
import type { AdminConfig } from '#lib/api/types.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent }) => {
	const { user } = await parent();
	if (!user?.admin_capabilities.manage_config) {
		redirect(307, '/instances');
	}
	return {
		config: await api.get<AdminConfig>('/admin/config').catch(failPage)
	};
};
