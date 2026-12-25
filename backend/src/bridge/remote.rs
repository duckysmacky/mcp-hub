use tokio_util::sync::CancellationToken;

use super::sessions::RecordedSessions;

/// What the hub keeps about a remote server in use by one profile. There is no process, so
/// stopping only cuts the streams that are open and forgets the sessions.
#[derive(Default)]
pub struct RemoteUpstream {
    pub owner_user_id: i64,
    pub instance_id: i64,
    pub sessions: RecordedSessions,
    pub stopped: CancellationToken,
}
