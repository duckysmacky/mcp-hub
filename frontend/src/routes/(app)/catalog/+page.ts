import { redirect } from '@sveltejs/kit';
import { api, failPage } from '#lib/api/client.ts';
import type { AdminCatalogResponse } from '#lib/api/types.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent }) => {
	const { user } = await parent();
	if (!user?.admin_capabilities.manage_catalog) {
		redirect(307, '/instances');
	}
	return {
		catalog: await api.get<AdminCatalogResponse>('/admin/catalog').catch(failPage)
	};
};
