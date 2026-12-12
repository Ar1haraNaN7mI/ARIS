use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The owner of the team run lease advances this clock. Workers only report
/// activity; a renewal never interrupts a model stream or dispatches a tool.
pub(super) struct AdminWindow {
    duration: Duration,
    pub(super) next: Instant,
    pub(super) progress: Arc<Mutex<Instant>>,
    number: usize,
}

impl AdminWindow {
    pub(super) fn new(started: Instant, seconds: u64) -> Self {
        let duration = Duration::from_secs(seconds.clamp(1, u64::from(u32::MAX)));
        Self {
            duration,
            next: started + duration,
            progress: Arc::new(Mutex::new(started)),
            number: 1,
        }
    }

    pub(super) fn advance(
        &mut self,
        now: Instant,
        waiting_for_approval: bool,
        native_timeout: Duration,
    ) -> anyhow::Result<usize> {
        let mut progress = self.progress.lock();
        if waiting_for_approval {
            // The approval manager owns the decision and its timeout.
            *progress = now;
        }
        let quiet = now.saturating_duration_since(*progress);
        // A short scheduling interval must not shorten the provider's window
        // for returning the first token of a long reasoning request.
        let idle_limit = (self.duration * 2)
            .max(Duration::from_secs(1800))
            .max(native_timeout);
        anyhow::ensure!(
            quiet < idle_limit,
            "Admin dispatch stalled: no model output, tool activity or lane completion for {}s",
            quiet.as_secs()
        );
        self.next = now + self.duration;
        self.number += 1;
        Ok(self.number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_expires_but_approval_and_real_progress_preserve_the_window() {
        let start = Instant::now();
        let after = |s| start + Duration::from_secs(s);
        let mut clock = AdminWindow::new(start, 100);
        assert_eq!(clock.advance(after(100), false, Duration::ZERO).unwrap(), 2);
        assert_eq!(clock.next, after(200));
        assert!(clock.advance(after(1800), false, Duration::ZERO).is_err());
        assert_eq!(clock.advance(after(1900), true, Duration::ZERO).unwrap(), 3);
        *clock.progress.lock() = after(2000);
        assert_eq!(
            clock.advance(after(3799), false, Duration::ZERO).unwrap(),
            4
        );
        assert!(clock.advance(after(3800), false, Duration::ZERO).is_err());
        assert!(clock
            .advance(after(3800), false, Duration::from_secs(3600))
            .is_ok());
        assert!(clock
            .advance(after(5600), false, Duration::from_secs(3600))
            .is_err());
        let legacy = AdminWindow::new(start, u64::MAX);
        assert_eq!(
            legacy.next.duration_since(start).as_secs(),
            u64::from(u32::MAX)
        );
    }
}
