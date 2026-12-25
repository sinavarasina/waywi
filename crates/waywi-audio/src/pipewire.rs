//! PipeWire audio backend implementation and process-wide `pw_init` guard.

pub(crate) mod pod;
pub(crate) mod state;
pub(crate) mod worker;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, Once};
use std::thread::{self, JoinHandle};

use pipewire as pw;
use pw::channel as pw_channel;
use waywi_core::error::{Result, WaywiError};
use waywi_core::sync::lock_recover;

use crate::backend::{AudioBackend, AudioCommand, AudioCommandSender, SharedAudioState};

/// Process-wide one-time `pipewire::init()` guard shared across audio mixer, playback, capture,
/// and privacy monitor workers.
pub fn ensure_pipewire_init() {
    static PW_INIT: Once = Once::new();
    PW_INIT.call_once(|| {
        pw::init();
    });
}

struct PwCommandSender {
    sender: Arc<Mutex<Option<pw_channel::Sender<AudioCommand>>>>,
    stop_cv: Arc<(Mutex<bool>, Condvar)>,
}

impl AudioCommandSender for PwCommandSender {
    fn send(&self, cmd: AudioCommand) -> Result<()> {
        if matches!(cmd, AudioCommand::Shutdown) {
            let mut stopped = lock_recover(&self.stop_cv.0);
            *stopped = true;
            self.stop_cv.1.notify_all();
        }
        let guard = self
            .sender
            .lock()
            .map_err(|_| WaywiError::audio("pipewire sender lock poisoned"))?;
        let Some(tx) = guard.as_ref() else {
            return Err(WaywiError::audio("pipewire worker channel is unavailable"));
        };
        tx.send(cmd)
            .map_err(|_| WaywiError::audio("pipewire worker channel disconnected"))
    }
}

/// PipeWire [`AudioBackend`] driving a `pipewire::main_loop` worker thread.
pub(crate) struct PipewireBackend;

impl AudioBackend for PipewireBackend {
    fn start(
        &self,
        shared: Arc<Mutex<SharedAudioState>>,
        stop_flag: Arc<AtomicBool>,
    ) -> Option<(Box<dyn AudioCommandSender>, JoinHandle<()>)> {
        let (tx, rx) = pw_channel::channel::<AudioCommand>();
        let sender_slot = Arc::new(Mutex::new(Some(tx)));
        let worker_sender_slot = Arc::clone(&sender_slot);
        let stop_cv = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_stop_cv = Arc::clone(&stop_cv);

        let join = thread::Builder::new()
            .name("waywi-pipewire".into())
            .spawn(move || {
                ensure_pipewire_init();
                let mut rx_slot = Some(rx);
                worker::run_worker_loop(
                    shared,
                    stop_flag,
                    worker_stop_cv,
                    &mut rx_slot,
                    &worker_sender_slot,
                );
            })
            .ok()?;

        Some((
            Box::new(PwCommandSender {
                sender: sender_slot,
                stop_cv,
            }),
            join,
        ))
    }
}
