//! PipeWire audio backend implementation.

pub(crate) mod pod;
pub(crate) mod worker;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use pipewire as pw;
use pw::channel as pw_channel;

use crate::error::{Result, WaywiError};
pub(crate) use crate::sync::ensure_pipewire_init as ensure_pw_init;

use super::backend::{AudioBackend, AudioCommand, AudioCommandSender, SharedAudioState};

struct PwCommandSender {
    sender: Arc<Mutex<Option<pw_channel::Sender<AudioCommand>>>>,
    stop_cv: Arc<(Mutex<bool>, Condvar)>,
}

impl AudioCommandSender for PwCommandSender {
    fn send(&self, cmd: AudioCommand) -> Result<()> {
        if matches!(cmd, AudioCommand::Shutdown) {
            let mut stopped = self.stop_cv.0.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            self.stop_cv.1.notify_all();
        }
        let guard = self
            .sender
            .lock()
            .map_err(|_| WaywiError::AudioError("pipewire sender lock poisoned".into()))?;
        let Some(tx) = guard.as_ref() else {
            return Err(WaywiError::AudioError(
                "pipewire worker channel is unavailable".into(),
            ));
        };
        tx.send(cmd)
            .map_err(|_| WaywiError::AudioError("pipewire worker channel disconnected".into()))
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
                ensure_pw_init();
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
