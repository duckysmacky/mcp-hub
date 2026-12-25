import { redirect } from '@sveltejs/kit';
import { api, failPage } from '#lib/api/client.ts';
import type { AdminInvite, AdminUser } from '#lib/api/types.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent }) => {
	const { user } = await parent();
	if (!user?.admin_capabilities.manage_users) {
		redirect(307, '/instances');
	}
	const [users, invites] = await Promise.all([
		api.get<AdminUser[]>('/admin/users').catch(failPage),
		api.get<AdminInvite[]>('/admin/invites').catch(failPage)
	]);
	return { users, invites };
};
