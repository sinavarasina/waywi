//! Freedesktop ScreenSaver D-Bus service provider (`org.freedesktop.ScreenSaver`).
//!
//! Exports `org.freedesktop.ScreenSaver` simultaneously at `/org/freedesktop/ScreenSaver` and the
//! legacy `/ScreenSaver` object path on the session bus, tracking per-sender `Inhibit` cookies
//! with automatic cleanup when inhibiting clients disconnect.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use futures_lite::StreamExt;
use zbus::interface;
use zbus::object_server::SignalEmitter;

use super::worker::{DbusWorkerHandle, race_stop};

pub(crate) const SCREENSAVER_BUS_NAME: &str = "org.freedesktop.ScreenSaver";
pub(crate) const SCREENSAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
pub(crate) const SCREENSAVER_LEGACY_PATH: &str = "/ScreenSaver";

const MAX_INHIBITORS: usize = 256;
const MAX_INHIBITORS_PER_SENDER: usize = 32;
const MAX_FIELD_BYTES: usize = 256;

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Truncates a string to at most `max_bytes` along a valid UTF-8 character boundary.
fn clamp_utf8(input: &str, max_bytes: usize) -> String {
    let trimmed = input.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in trimmed.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    trimmed.get(..end).unwrap_or("").to_owned()
}

/// Active `org.freedesktop.ScreenSaver.Inhibit` hold registered by a session D-Bus client.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSaverInhibitor {
    /// Non-zero cookie returned to the inhibiting application.
    pub cookie: u32,
    /// Unique D-Bus bus name of the inhibiting client (e.g. `":1.42"`).
    pub sender: String,
    /// Application name reported by the client.
    pub app_name: String,
    /// Human-readable inhibit reason reported by the client.
    pub reason: String,
}

/// Events emitted by `Dbus::screensaver_server` when hosting `org.freedesktop.ScreenSaver`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenSaverServerEvent {
    /// The server claimed `org.freedesktop.ScreenSaver` and is ready for requests.
    Ready,
    /// A client called `org.freedesktop.ScreenSaver.Lock`.
    LockRequested,
    /// A client called `org.freedesktop.ScreenSaver.SetActive(value)`.
    ///
    /// The server does not mutate lock state unilaterally; the host application decides whether to
    /// activate/deactivate and reports authoritative state back via
    /// [`ScreenSaverClient::set_server_active`](super::ScreenSaverClient::set_server_active).
    SetActiveRequested(bool),
    /// A client called `org.freedesktop.ScreenSaver.SimulateUserActivity`.
    SimulateUserActivity,
    /// A client acquired an idle/screensaver inhibit hold via `Inhibit`.
    Inhibited(ScreenSaverInhibitor),
    /// An inhibit hold was released via `UnInhibit` or automatically on client disconnect.
    Uninhibited {
        cookie: u32,
        client_disconnected: bool,
    },
    /// The server could not claim `org.freedesktop.ScreenSaver` or encountered a fatal bus error.
    ServerError(String),
}

/// Pure, clock-injectable state machine for the `org.freedesktop.ScreenSaver` server.
#[derive(Debug)]
struct ScreenSaverCoreState {
    active: bool,
    active_since: Option<Instant>,
    idle_since: Option<Instant>,
    next_cookie: u32,
    inhibitors: BTreeMap<u32, ScreenSaverInhibitor>,
}

impl Default for ScreenSaverCoreState {
    fn default() -> Self {
        Self {
            active: false,
            active_since: None,
            idle_since: None,
            next_cookie: 1,
            inhibitors: BTreeMap::new(),
        }
    }
}

impl ScreenSaverCoreState {
    fn is_active(&self) -> bool {
        self.active
    }

    /// Updates authoritative active state, returning `true` if the value actually changed.
    fn set_active(&mut self, active: bool, now: Instant) -> bool {
        if self.active == active {
            return false;
        }
        self.active = active;
        self.active_since = active.then_some(now);
        true
    }

    fn active_time_secs(&self, now: Instant) -> u32 {
        if !self.active {
            return 0;
        }
        self.active_since
            .map(|since| now.saturating_duration_since(since).as_secs())
            .and_then(|secs| u32::try_from(secs).ok())
            .unwrap_or(u32::MAX)
    }

    fn set_idle(&mut self, idle: bool, now: Instant) {
        if idle {
            self.idle_since.get_or_insert(now);
        } else {
            self.idle_since = None;
        }
    }

    fn reset_idle(&mut self) {
        self.idle_since = None;
    }

    fn session_idle_time_secs(&self, now: Instant) -> u32 {
        self.idle_since
            .map(|since| now.saturating_duration_since(since).as_secs())
            .and_then(|secs| u32::try_from(secs).ok())
            .unwrap_or(0)
    }

    fn allocate_cookie(&mut self) -> Option<u32> {
        for _ in 0..=MAX_INHIBITORS {
            let candidate = if self.next_cookie == 0 {
                1
            } else {
                self.next_cookie
            };
            self.next_cookie = candidate.wrapping_add(1).max(1);
            if !self.inhibitors.contains_key(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    fn inhibit(
        &mut self,
        sender: String,
        app_name: &str,
        reason: &str,
    ) -> std::result::Result<ScreenSaverInhibitor, &'static str> {
        if self.inhibitors.len() >= MAX_INHIBITORS {
            return Err("maximum number of active screensaver inhibitors reached");
        }
        if !sender.is_empty() {
            let sender_count = self
                .inhibitors
                .values()
                .filter(|entry| entry.sender == sender)
                .count();
            if sender_count >= MAX_INHIBITORS_PER_SENDER {
                return Err("sender exceeded per-client screensaver inhibitor limit");
            }
        }
        let cookie = self
            .allocate_cookie()
            .ok_or("failed to allocate screensaver inhibit cookie")?;
        let entry = ScreenSaverInhibitor {
            cookie,
            sender,
            app_name: clamp_utf8(app_name, MAX_FIELD_BYTES),
            reason: clamp_utf8(reason, MAX_FIELD_BYTES),
        };
        self.inhibitors.insert(cookie, entry.clone());
        Ok(entry)
    }

    fn uninhibit(&mut self, cookie: u32, caller_sender: Option<&str>) -> bool {
        let Some(existing) = self.inhibitors.get(&cookie) else {
            return false;
        };
        if let Some(caller) = caller_sender
            && !existing.sender.is_empty()
            && existing.sender != caller
        {
            return false;
        }
        self.inhibitors.remove(&cookie).is_some()
    }

    fn remove_for_sender(&mut self, sender: &str) -> Vec<u32> {
        if sender.is_empty() {
            return Vec::new();
        }
        let stale: Vec<u32> = self
            .inhibitors
            .iter()
            .filter_map(|(&cookie, entry)| (entry.sender == sender).then_some(cookie))
            .collect();
        for &cookie in &stale {
            self.inhibitors.remove(&cookie);
        }
        stale
    }

    fn inhibitors(&self) -> Vec<ScreenSaverInhibitor> {
        self.inhibitors.values().cloned().collect()
    }

    fn is_inhibited(&self) -> bool {
        !self.inhibitors.is_empty()
    }

    fn clear_inhibitors(&mut self) {
        self.inhibitors.clear();
    }
}

/// Shared state bridging [`ScreenSaverClient`](super::ScreenSaverClient) and
/// [`ScreenSaverServerWorker`].
#[derive(Default)]
pub(crate) struct ScreenSaverServerState {
    conn: Mutex<Option<zbus::Connection>>,
    core: Mutex<ScreenSaverCoreState>,
}

impl ScreenSaverServerState {
    pub(crate) fn connection(&self) -> Option<zbus::Connection> {
        lock_recover(&self.conn).clone()
    }

    fn set_connection(&self, conn: Option<zbus::Connection>) {
        *lock_recover(&self.conn) = conn;
    }

    pub(crate) fn set_active(&self, active: bool) -> bool {
        lock_recover(&self.core).set_active(active, Instant::now())
    }

    pub(crate) fn set_idle(&self, idle: bool) {
        lock_recover(&self.core).set_idle(idle, Instant::now());
    }

    pub(crate) fn inhibitors(&self) -> Vec<ScreenSaverInhibitor> {
        lock_recover(&self.core).inhibitors()
    }

    pub(crate) fn is_inhibited(&self) -> bool {
        lock_recover(&self.core).is_inhibited()
    }

    fn clear_session_inhibitors(&self) {
        lock_recover(&self.core).clear_inhibitors();
    }
}

pub(crate) struct ScreenSaverIface {
    sender: calloop::channel::Sender<ScreenSaverServerEvent>,
    state: Arc<ScreenSaverServerState>,
}

#[interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaverIface {
    #[zbus(name = "GetActive")]
    async fn get_active(&self) -> bool {
        lock_recover(&self.state.core).is_active()
    }

    #[zbus(name = "GetActiveTime")]
    async fn get_active_time(&self) -> u32 {
        lock_recover(&self.state.core).active_time_secs(Instant::now())
    }

    #[zbus(name = "GetSessionIdleTime")]
    async fn get_session_idle_time(&self) -> u32 {
        lock_recover(&self.state.core).session_idle_time_secs(Instant::now())
    }

    #[zbus(name = "SetActive")]
    async fn set_active(&self, value: bool) -> bool {
        // Best-effort event delivery; receiver only drops on worker shutdown.
        let _ = self
            .sender
            .send(ScreenSaverServerEvent::SetActiveRequested(value));
        lock_recover(&self.state.core).is_active()
    }

    #[zbus(name = "Lock")]
    async fn lock(&self) {
        // Best-effort event delivery; receiver only drops on worker shutdown.
        let _ = self.sender.send(ScreenSaverServerEvent::LockRequested);
    }

    #[zbus(name = "SimulateUserActivity")]
    async fn simulate_user_activity(&self) {
        lock_recover(&self.state.core).reset_idle();
        // Best-effort event delivery; receiver only drops on worker shutdown.
        let _ = self
            .sender
            .send(ScreenSaverServerEvent::SimulateUserActivity);
    }

    #[zbus(name = "Inhibit")]
    async fn inhibit(
        &self,
        application_name: String,
        reason_for_inhibit: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<u32> {
        let sender_name = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let entry = lock_recover(&self.state.core)
            .inhibit(sender_name, &application_name, &reason_for_inhibit)
            .map_err(|msg| zbus::fdo::Error::LimitsExceeded(msg.to_owned()))?;
        let cookie = entry.cookie;
        // Best-effort event delivery; receiver only drops on worker shutdown.
        let _ = self.sender.send(ScreenSaverServerEvent::Inhibited(entry));
        Ok(cookie)
    }

    #[zbus(name = "UnInhibit")]
    async fn un_inhibit(&self, cookie: u32, #[zbus(header)] header: zbus::message::Header<'_>) {
        let caller = header.sender().map(|s| s.as_str());
        if lock_recover(&self.state.core).uninhibit(cookie, caller) {
            // Best-effort event delivery; receiver only drops on worker shutdown.
            let _ = self.sender.send(ScreenSaverServerEvent::Uninhibited {
                cookie,
                client_disconnected: false,
            });
        }
    }

    #[zbus(signal)]
    pub(crate) async fn active_changed(
        emitter: &SignalEmitter<'_>,
        is_active: bool,
    ) -> zbus::Result<()>;
}

/// Background worker owning the session `org.freedesktop.ScreenSaver` D-Bus service.
///
/// Releases the bus name and clears tracked inhibit holds automatically when dropped.
pub struct ScreenSaverServerWorker {
    state: Arc<ScreenSaverServerState>,
    handle: DbusWorkerHandle,
}

impl ScreenSaverServerWorker {
    pub(crate) fn spawn(
        sender: calloop::channel::Sender<ScreenSaverServerEvent>,
        state: Arc<ScreenSaverServerState>,
    ) -> Self {
        let state_for_thread = Arc::clone(&state);
        let handle = DbusWorkerHandle::spawn("waywi-dbus-screensaver-srv", move |stop| {
            futures_lite::future::block_on(async move {
                let primary_iface = ScreenSaverIface {
                    sender: sender.clone(),
                    state: Arc::clone(&state_for_thread),
                };
                let legacy_iface = ScreenSaverIface {
                    sender: sender.clone(),
                    state: Arc::clone(&state_for_thread),
                };
                let conn_opt = race_stop(&stop, async move {
                    let builder = zbus::connection::Builder::session()?
                        .name(SCREENSAVER_BUS_NAME)?
                        .serve_at(SCREENSAVER_PATH, primary_iface)?
                        .serve_at(SCREENSAVER_LEGACY_PATH, legacy_iface)?;
                    builder.build().await
                })
                .await;
                let Some(conn_res) = conn_opt else {
                    return;
                };
                let conn = match conn_res {
                    Ok(c) => c,
                    Err(err) => {
                        // Best-effort error reporting on startup failure.
                        let _ = sender.send(ScreenSaverServerEvent::ServerError(format!(
                            "failed to claim {SCREENSAVER_BUS_NAME}: {err}"
                        )));
                        return;
                    }
                };

                state_for_thread.set_connection(Some(conn.clone()));
                // Best-effort readiness event; receiver only drops on teardown.
                let _ = sender.send(ScreenSaverServerEvent::Ready);

                // Watch bus disconnects (`NameOwnerChanged` with empty new_owner) so crashed
                // inhibiting clients never leak permanent screen-lock inhibitions.
                let rule = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.freedesktop.DBus")
                    .and_then(|b| b.interface("org.freedesktop.DBus"))
                    .and_then(|b| b.member("NameOwnerChanged"))
                    .and_then(|b| b.arg(2, ""));

                if let Ok(rule) = rule
                    && let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule.build(), &conn, Some(64)).await
                {
                    while !stop.is_stopped() {
                        let Some(Some(Ok(msg))) = race_stop(&stop, stream.next()).await else {
                            break;
                        };
                        if let Ok((name, old_owner, new_owner)) =
                            msg.body().deserialize::<(String, String, String)>()
                            && new_owner.is_empty()
                        {
                            let dead = if old_owner.is_empty() {
                                name.as_str()
                            } else {
                                old_owner.as_str()
                            };
                            let removed =
                                lock_recover(&state_for_thread.core).remove_for_sender(dead);
                            for cookie in removed {
                                // Best-effort event delivery during normal operation.
                                let _ = sender.send(ScreenSaverServerEvent::Uninhibited {
                                    cookie,
                                    client_disconnected: true,
                                });
                            }
                        }
                    }
                } else {
                    stop.wait_stopped().await;
                }

                state_for_thread.set_connection(None);
                state_for_thread.clear_session_inhibitors();
                drop(conn);
            });
        });

        Self { state, handle }
    }
}

impl Drop for ScreenSaverServerWorker {
    fn drop(&mut self) {
        self.handle.trigger_stop();
        self.state.set_connection(None);
    }
}

impl std::fmt::Debug for ScreenSaverServerWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenSaverServerWorker")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn screensaver_state_tracks_active_idle_cookies_caps_and_sender_cleanup() {
        let mut st = ScreenSaverCoreState::default();
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(12);
        let t2 = t0 + Duration::from_secs(30);

        assert!(!st.is_active());
        assert_eq!(st.active_time_secs(t1), 0);
        assert!(st.set_active(true, t0));
        assert!(!st.set_active(true, t1));
        assert_eq!(st.active_time_secs(t1), 12);
        assert!(st.set_active(false, t2));
        assert_eq!(st.active_time_secs(t2), 0);

        st.set_idle(true, t0);
        assert_eq!(st.session_idle_time_secs(t1), 12);
        st.reset_idle();
        assert_eq!(st.session_idle_time_secs(t2), 0);

        let i1 = st.inhibit(":1.10".into(), "mpv", "Playing video").unwrap();
        let i2 = st.inhibit(":1.10".into(), "mpv", "Fullscreen").unwrap();
        let i3 = st.inhibit(":1.20".into(), "steam", "Gaming").unwrap();
        assert_ne!(i1.cookie, 0);
        assert_ne!(i1.cookie, i2.cookie);
        assert!(st.is_inhibited());
        assert_eq!(st.inhibitors().len(), 3);

        // Wrong sender cannot uninhibit another client's cookie.
        assert!(!st.uninhibit(i3.cookie, Some(":1.10")));
        assert!(st.uninhibit(i3.cookie, Some(":1.20")));

        // Sender disconnect cleans up all cookies owned by `:1.10`.
        let removed = st.remove_for_sender(":1.10");
        assert_eq!(removed, vec![i1.cookie, i2.cookie]);
        assert!(!st.is_inhibited());
    }

    #[test]
    fn screensaver_inhibit_enforces_per_sender_cap_and_utf8_clamping() {
        let mut st = ScreenSaverCoreState::default();
        let emoji_heavy = "🔒".repeat(100);
        let clamped = clamp_utf8(&emoji_heavy, MAX_FIELD_BYTES);
        assert!(clamped.len() <= MAX_FIELD_BYTES);
        assert!(clamped.chars().all(|c| c == '🔒'));

        for idx in 0..MAX_INHIBITORS_PER_SENDER {
            st.inhibit(":1.99".into(), "app", &format!("reason {idx}"))
                .unwrap();
        }
        assert!(st.inhibit(":1.99".into(), "app", "overflow").is_err());
        // Different sender can still inhibit while under global cap.
        assert!(st.inhibit(":1.100".into(), "other", "ok").is_ok());
    }
}
