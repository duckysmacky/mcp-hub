use std::{
    collections::{HashSet, VecDeque},
    sync::Mutex,
};

const MAX_RECORDED_SESSIONS: usize = 1024;

/// The upstream session ids this hub has seen. Only these may be used by clients.
// ponytail: a capped FIFO, so a long-lived upstream can't grow it forever. A session
// pushed out gets 404 and re-initializes; track upstream expiry if that ever bites.
#[derive(Default)]
pub struct RecordedSessions(Mutex<Recorded>);

#[derive(Default)]
struct Recorded {
    ids: HashSet<String>,
    order: VecDeque<String>,
}

impl RecordedSessions {
    fn recorded(&self) -> std::sync::MutexGuard<'_, Recorded> {
        self.0.lock().expect("no code panics holding this lock")
    }

    pub fn record(&self, session_id: &str) {
        let mut recorded = self.recorded();
        if recorded.ids.insert(session_id.to_owned()) {
            recorded.order.push_back(session_id.to_owned());
        }
        while recorded.order.len() > MAX_RECORDED_SESSIONS {
            if let Some(oldest) = recorded.order.pop_front() {
                recorded.ids.remove(&oldest);
            }
        }
    }

    pub fn contains(&self, session_id: &str) -> bool {
        self.recorded().ids.contains(session_id)
    }

    pub fn forget(&self, session_id: &str) {
        let mut recorded = self.recorded();
        if recorded.ids.remove(session_id) {
            recorded.order.retain(|id| id != session_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_session_goes_first_at_the_cap() {
        let sessions = RecordedSessions::default();
        for number in 0..=MAX_RECORDED_SESSIONS {
            sessions.record(&number.to_string());
        }
        assert!(!sessions.contains("0"));
        assert!(sessions.contains("1"));
        sessions.forget("1");
        assert!(!sessions.contains("1"));
    }
}
