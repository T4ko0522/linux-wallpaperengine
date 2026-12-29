//! Playlist selection is durable; each timer advance is a transient transition.
use super::*;

pub(super) struct PlaylistState {
    pub cursor: Cursor,
    next_at: Option<BootTimeMs>,
    sampled_at: BootTimeMs,
}

impl PlaylistState {
    pub fn new(cursor: Cursor, now: BootTimeMs) -> Self {
        Self {
            cursor,
            next_at: None,
            sampled_at: now,
        }
    }

    pub fn presented(&mut self, now: BootTimeMs) {
        if self.next_at.is_none() {
            self.restart(now);
        }
    }

    fn restart(&mut self, now: BootTimeMs) {
        self.next_at = self.cursor.interval().map(|delay| {
            BootTimeMs(
                now.0
                    .saturating_add(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX)),
            )
        });
        self.sampled_at = now;
    }

    pub(super) fn due(&mut self, now: BootTimeMs, paused: bool, low_vram: bool) -> bool {
        // A timer advance would allocate another renderer during resource suspension.
        let frozen = low_vram || (paused && !self.cursor.update_on_pause());
        if frozen && let Some(deadline) = &mut self.next_at {
            deadline.0 = deadline
                .0
                .saturating_add(now.0.saturating_sub(self.sampled_at.0));
        }
        self.sampled_at = now;
        !frozen && self.next_at.is_some_and(|deadline| now.0 >= deadline.0)
    }
}

impl<B: Backend, C: MonotonicClock + Clone> SettingsExecution<B, C> {
    pub(super) fn playlist_loaded(
        &mut self,
        session: NativeId,
        result: io::Result<(Cursor, Box<Wallpaper>)>,
        ledger: &mut Ledger<Clock>,
    ) {
        let Some(lease) = self.leases.get(&session).filter(|l| l.playlist_pending) else {
            return;
        };
        if lease.stopping {
            let lease = self.leases.remove(&session).unwrap();
            let actions = self
                .transition
                .released(lease.lease)
                .expect("stopped pending playlist");
            self.actions(actions, ledger);
            return;
        }
        match result {
            Ok((cursor, wallpaper)) => {
                let wallpaper = *wallpaper;
                let lease = self.leases.get_mut(&session).unwrap();
                lease.playlist_pending = false;
                lease.source = wallpaper.source.clone();
                lease.workshop_id = wallpaper.workshop_id.clone();
                lease.playlist = Some(PlaylistState::new(cursor, self.clock.now()));
                self.backend.configure(&self.visible.general);
                self.backend.command(BackendCommand::Prepare {
                    session,
                    generation: lease.request_generation,
                    wallpaper: Box::new(wallpaper),
                });
            }
            Err(error) => {
                let reason = format!("playlist load failed: {error}");
                let attempt = lease.attempt;
                let work = self
                    .work
                    .iter_mut()
                    .find(|work| work.attempt == Some(attempt));
                lease.log_failure(work.as_ref().map(|work| &work.key), &reason);
                if let Some(work) = work {
                    work.diagnostic = Some(reason);
                    work.failure_logged = true;
                }
                let actions = self.transition.failed(&self.leases[&session].lease);
                self.actions(actions, ledger);
                let lease = self.leases.remove(&session).expect("failed playlist lease");
                let actions = self
                    .transition
                    .released(lease.lease)
                    .expect("failed playlist never reached backend");
                self.actions(actions, ledger);
            }
        }
    }

    pub(super) fn advance_playlist(&mut self, ledger: &mut Ledger<Clock>) {
        if self.reassignment_pending
            || !self.connected
            || !self.work.is_empty()
            || !self.following.is_empty()
            || self.saving
            || self.retry_save.is_some()
            || self.pending_follow.is_some()
            || self.follow_gate.is_some()
            || self.reconnect_read.is_some()
            || self.reconnect_wanted
            || self.current_intent != PlaybackIntent::Playing
            || self.transition.live_count() != 1
            || self.transition.unsaved()
        {
            return;
        }
        let Some(displayed) = self.transition.displayed() else {
            return;
        };
        let Some(lease) = self
            .leases
            .values_mut()
            .find(|l| l.attempt == displayed && !l.stopping)
        else {
            return;
        };
        let paused = self.transition.lifecycle(lease.lease.id()) == Some(Lifecycle::Paused);
        let Some(playlist) = lease.playlist.as_mut() else {
            return;
        };
        if !playlist.due(self.clock.now(), paused, self.low_vram) {
            return;
        }
        let saved = playback(&self.visible, &self.output);
        // A concurrently changed assignment must never be advanced as this playlist.
        if saved.intent != PlaybackIntent::Playing
            || saved.assignment.as_ref().map(|a| &a.wallpaper) != Some(&lease.assignment.wallpaper)
        {
            return;
        }
        let Ok(generation) = self.transition.next_attempt() else {
            return;
        };
        let cursor = playlist.cursor.next();
        // On a failed item, continue with the following candidate at the next deadline.
        playlist.cursor = cursor.clone();
        playlist.restart(self.clock.now());
        self.following.insert(
            generation,
            Follow {
                saved: saved.clone(),
                local_frontier: self.latest.clone(),
                playlist: Some(cursor),
            },
        );
        let request = Request {
            ticket: Ticket::Follow(generation),
            generation,
            persistence: Persistence::Advance(Box::new(saved)),
        };
        match self.transition.replace(request) {
            Ok(actions) => self.actions(actions, ledger),
            Err(_) => {
                self.following.remove(&generation);
            }
        }
    }
}
