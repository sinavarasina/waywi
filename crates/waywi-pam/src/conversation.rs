//! Pure-Rust conversation channels, session coordination, and non-blocking worker lifecycle.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use waywi_core::SecretString;
use waywi_core::error::{Error as WaywiError, Result};

use crate::types::{PamAuthOptions, PamAuthOutcome, PamEvent};

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Prompt style forwarded from PAM to the conversation sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PamPromptKind {
    EchoOff,
    EchoOn,
    ErrorMsg,
    TextInfo,
}

/// Sink notified synchronously from the PAM conversation callback on the worker thread.
pub(crate) trait PamConversationHandler {
    fn on_prompt(&mut self, kind: PamPromptKind, message: &str) -> Option<SecretString>;
}

/// Bounded multi-step response queue with volatile secret zeroization and prompt cancellation.
pub(crate) struct PamResponseChannel {
    state: Mutex<(VecDeque<SecretString>, bool)>,
    cvar: Condvar,
}

impl PamResponseChannel {
    pub(crate) fn new(initial_response: Option<SecretString>) -> Arc<Self> {
        let mut queue = VecDeque::new();
        if let Some(resp) = initial_response {
            queue.push_back(resp);
        }
        Arc::new(Self {
            state: Mutex::new((queue, false)),
            cvar: Condvar::new(),
        })
    }

    /// Pushes a secret response for the next waiting prompt. Returns `false` if already closed.
    pub(crate) fn send(&self, response: SecretString) -> bool {
        let mut guard = lock_recover(&self.state);
        if guard.1 {
            drop(response);
            return false;
        }
        guard.0.push_back(response);
        self.cvar.notify_one();
        true
    }

    /// Waits for the next secret response, returning `None` if closed/cancelled.
    pub(crate) fn recv(&self) -> Option<SecretString> {
        let mut guard = lock_recover(&self.state);
        while guard.0.is_empty() && !guard.1 {
            guard = self
                .cvar
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        guard.0.pop_front()
    }

    /// Returns `true` if this channel has been closed or cancelled.
    pub(crate) fn is_closed(&self) -> bool {
        lock_recover(&self.state).1
    }

    /// Closes the channel, volatile-zeroizing any unread secrets and waking blocked readers.
    pub(crate) fn close(&self) {
        let mut guard = lock_recover(&self.state);
        guard.1 = true;
        guard.0.clear();
        self.cvar.notify_all();
    }
}

impl Drop for PamResponseChannel {
    fn drop(&mut self) {
        self.close();
    }
}

/// One-shot conversation handler supplying a single upfront secret password.
pub(crate) struct OneShotHandler {
    password: Option<SecretString>,
    pub(crate) last_error: Option<String>,
}

impl OneShotHandler {
    pub(crate) fn new(password: SecretString) -> Self {
        Self {
            password: Some(password),
            last_error: None,
        }
    }
}

impl PamConversationHandler for OneShotHandler {
    fn on_prompt(&mut self, kind: PamPromptKind, message: &str) -> Option<SecretString> {
        match kind {
            PamPromptKind::EchoOff => self.password.take(),
            PamPromptKind::EchoOn => None,
            PamPromptKind::ErrorMsg => {
                if !message.trim().is_empty() {
                    self.last_error = Some(message.trim().to_owned());
                }
                Some(SecretString::new(String::new()))
            }
            PamPromptKind::TextInfo => Some(SecretString::new(String::new())),
        }
    }
}

/// Interactive conversation handler streaming PAM prompts over a `calloop` channel and awaiting
/// responses on a [`PamResponseChannel`].
pub(crate) struct ChannelConversationHandler {
    sender: calloop::channel::Sender<PamEvent>,
    responses: Arc<PamResponseChannel>,
}

impl ChannelConversationHandler {
    pub(crate) fn new(
        sender: calloop::channel::Sender<PamEvent>,
        responses: Arc<PamResponseChannel>,
    ) -> Self {
        Self { sender, responses }
    }
}

impl PamConversationHandler for ChannelConversationHandler {
    fn on_prompt(&mut self, kind: PamPromptKind, message: &str) -> Option<SecretString> {
        if self.responses.is_closed() {
            return None;
        }
        match kind {
            PamPromptKind::EchoOff | PamPromptKind::EchoOn => {
                let echo = kind == PamPromptKind::EchoOn;
                // Receiver disconnects only during worker shutdown; safe to ignore send error.
                let _ = self.sender.send(PamEvent::Prompt {
                    message: message.to_owned(),
                    echo,
                });
                self.responses.recv()
            }
            PamPromptKind::TextInfo => {
                // Best-effort event forwarding.
                let _ = self.sender.send(PamEvent::Info(message.to_owned()));
                Some(SecretString::new(String::new()))
            }
            PamPromptKind::ErrorMsg => {
                // Best-effort event forwarding.
                let _ = self.sender.send(PamEvent::ErrorMsg(message.to_owned()));
                Some(SecretString::new(String::new()))
            }
        }
    }
}

/// Backend abstraction enabling deterministic headless testing of [`PamAuthWorker`] without host
/// PAM or `/etc/shadow`.
pub(crate) trait PamTransactionRunner: Send + 'static {
    fn run(
        &self,
        options: &PamAuthOptions,
        handler: &mut dyn PamConversationHandler,
    ) -> Result<PamAuthOutcome>;
}

/// Shared state linking [`PamClient`] methods on the UI thread with the active [`PamAuthWorker`].
#[derive(Default)]
pub struct PamClient {
    active_channel: Arc<Mutex<Option<Arc<PamResponseChannel>>>>,
}

impl std::fmt::Debug for PamClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PamClient").finish_non_exhaustive()
    }
}

impl PamClient {
    /// Creates a new neutral PAM client coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Submits a secret response (password, PIN, OTP, etc.) to the active interactive PAM
    /// conversation started via [`Self::spawn_auth_worker`] or `Pam::authenticate`.
    pub fn submit_response(&self, response: impl Into<SecretString>) -> Result<()> {
        let secret = response.into();
        let ch = lock_recover(&self.active_channel).clone().ok_or_else(|| {
            WaywiError::invalid_state("no active PAM authentication session awaiting response")
        })?;
        if !ch.send(secret) {
            return Err(WaywiError::invalid_state(
                "active PAM authentication session already closed",
            ));
        }
        Ok(())
    }

    /// Cancels the active interactive PAM conversation, unblocking any waiting prompt immediately.
    pub fn cancel(&self) -> Result<()> {
        let ch = lock_recover(&self.active_channel).take().ok_or_else(|| {
            WaywiError::invalid_state("no active PAM authentication session to cancel")
        })?;
        ch.close();
        Ok(())
    }

    /// Spawns a lazy background PAM authentication worker for `options`, streaming [`PamEvent`]s
    /// over `sender`.
    ///
    /// If `initial_response` is `Some`, it is queued automatically for the first `EchoOff` prompt
    /// while still supporting follow-up prompts (such as 2FA/OTP) via [`Self::submit_response`].
    #[must_use]
    pub fn spawn_auth_worker(
        &self,
        options: PamAuthOptions,
        initial_response: Option<SecretString>,
        sender: calloop::channel::Sender<PamEvent>,
    ) -> PamAuthWorker {
        self.spawn_auth_worker_with_runner(
            options,
            initial_response,
            sender,
            crate::ffi::SystemPamRunner,
        )
    }

    pub(crate) fn spawn_auth_worker_with_runner<R: PamTransactionRunner>(
        &self,
        options: PamAuthOptions,
        initial_response: Option<SecretString>,
        sender: calloop::channel::Sender<PamEvent>,
        runner: R,
    ) -> PamAuthWorker {
        let channel = PamResponseChannel::new(initial_response);
        let prev = lock_recover(&self.active_channel).replace(Arc::clone(&channel));
        if let Some(old) = prev {
            old.close();
        }
        let active_slot = Arc::clone(&self.active_channel);
        let ch_thread = Arc::clone(&channel);
        let join = std::thread::Builder::new()
            .name("waywi-pam-auth".to_owned())
            .spawn(move || {
                let mut handler =
                    ChannelConversationHandler::new(sender.clone(), Arc::clone(&ch_thread));
                let result = runner.run(&options, &mut handler);
                let terminal = if ch_thread.is_closed() {
                    PamEvent::Cancelled
                } else {
                    match result {
                        Ok(PamAuthOutcome::Authenticated) => PamEvent::Authenticated,
                        Ok(PamAuthOutcome::Failed { status, message }) => {
                            PamEvent::Failed { status, message }
                        }
                        Ok(PamAuthOutcome::Cancelled) => PamEvent::Cancelled,
                        Err(err) => PamEvent::Failed {
                            status: crate::types::PamStatus::Other(-1),
                            message: err.to_string(),
                        },
                    }
                };
                // Best-effort delivery of terminal outcome; receiver drops only on teardown.
                let _ = sender.send(terminal);
                ch_thread.close();
                let mut guard = lock_recover(&active_slot);
                if guard
                    .as_ref()
                    .is_some_and(|cur| Arc::ptr_eq(cur, &ch_thread))
                {
                    *guard = None;
                }
            })
            .ok();
        PamAuthWorker {
            channel,
            active_slot: Arc::clone(&self.active_channel),
            join,
        }
    }
}

/// RAII handle owning a background interactive PAM authentication attempt.
///
/// Dropping the worker closes the conversation channel immediately (causing any waiting PAM
/// prompt to return `PAM_CONV_ERR`) and retires the worker thread off the UI thread so
/// `pam_faildelay` never stalls event-loop teardown.
pub struct PamAuthWorker {
    channel: Arc<PamResponseChannel>,
    active_slot: Arc<Mutex<Option<Arc<PamResponseChannel>>>>,
    join: Option<JoinHandle<()>>,
}

impl Drop for PamAuthWorker {
    fn drop(&mut self) {
        self.channel.close();
        let mut guard = lock_recover(&self.active_slot);
        if guard
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.channel))
        {
            *guard = None;
        }
        drop(guard);
        if let Some(handle) = self.join.take() {
            waywi_core::sync::retire_thread(handle);
        }
    }
}

impl std::fmt::Debug for PamAuthWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PamAuthWorker").finish_non_exhaustive()
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PamClient>();
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PamStatus;

    struct MockPamRunner {
        expected_pw: &'static str,
        expected_otp: &'static str,
    }

    impl PamTransactionRunner for MockPamRunner {
        fn run(
            &self,
            options: &PamAuthOptions,
            handler: &mut dyn PamConversationHandler,
        ) -> Result<PamAuthOutcome> {
            options.validate()?;
            let _ = handler.on_prompt(PamPromptKind::TextInfo, "Starting auth");
            let Some(pw) = handler.on_prompt(PamPromptKind::EchoOff, "Password:") else {
                return Ok(PamAuthOutcome::Cancelled);
            };
            let Some(otp) = handler.on_prompt(PamPromptKind::EchoOn, "OTP:") else {
                return Ok(PamAuthOutcome::Cancelled);
            };
            if pw.expose_secret() == self.expected_pw && otp.expose_secret() == self.expected_otp {
                Ok(PamAuthOutcome::Authenticated)
            } else {
                Ok(PamAuthOutcome::Failed {
                    status: PamStatus::AuthError,
                    message: "Authentication failure".to_owned(),
                })
            }
        }
    }

    #[test]
    fn interactive_pam_worker_handles_multistep_prompts_and_cancellation() {
        let client = PamClient::new();
        let (tx, rx) = calloop::channel::channel();
        let worker = client.spawn_auth_worker_with_runner(
            PamAuthOptions::new("login", "alice"),
            Some(SecretString::new("secret-pw")),
            tx,
            MockPamRunner {
                expected_pw: "secret-pw",
                expected_otp: "424242",
            },
        );
        client.submit_response(SecretString::new("424242")).unwrap();

        let mut events = Vec::new();
        while events.last() != Some(&PamEvent::Authenticated) {
            if let Ok(ev) = rx.recv() {
                events.push(ev);
            } else {
                break;
            }
        }
        drop(worker);
        assert!(events.contains(&PamEvent::Info("Starting auth".to_owned())));
        assert!(events.contains(&PamEvent::Prompt {
            message: "Password:".to_owned(),
            echo: false,
        }));
        assert!(events.contains(&PamEvent::Prompt {
            message: "OTP:".to_owned(),
            echo: true,
        }));
        assert_eq!(events.last(), Some(&PamEvent::Authenticated));

        // Cancellation unblocks a waiting prompt immediately.
        let (tx2, rx2) = calloop::channel::channel();
        let worker2 = client.spawn_auth_worker_with_runner(
            PamAuthOptions::new("login", "alice"),
            None,
            tx2,
            MockPamRunner {
                expected_pw: "secret-pw",
                expected_otp: "424242",
            },
        );
        client.cancel().unwrap();
        let mut last = None;
        while let Ok(ev) = rx2.recv() {
            let done = matches!(ev, PamEvent::Cancelled | PamEvent::Failed { .. });
            last = Some(ev);
            if done {
                break;
            }
        }
        drop(worker2);
        assert_eq!(last, Some(PamEvent::Cancelled));
    }

    #[test]
    fn response_channel_closes_and_zeroizes_unread_secrets() {
        let ch = PamResponseChannel::new(Some(SecretString::new("unread-secret")));
        assert!(!ch.is_closed());
        ch.close();
        assert!(ch.is_closed());
        assert!(!ch.send(SecretString::new("rejected-after-close")));
        assert!(ch.recv().is_none());
    }
}
