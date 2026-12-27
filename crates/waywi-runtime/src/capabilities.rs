pub use waywi_core::capabilities::{Capabilities, Capability};

/// Extension helpers populating compile-time feature capabilities and live capability subscriptions.
pub trait CapabilitiesExt: Sized {
    /// Creates a capability set populated with features compiled into this build.
    #[must_use]
    fn from_compile_features() -> Self;

    /// Subscribes to live Wayland seat/protocol capability changes (zero threads/polling).
    fn subscribe<M: 'static>(
        map: impl Fn(Capabilities) -> M + 'static,
    ) -> crate::subscription::Subscription<M>;
}

impl CapabilitiesExt for Capabilities {
    fn from_compile_features() -> Self {
        let mut caps = Self::new();
        caps.set(
            Capability::SoftwareRenderer,
            cfg!(feature = "renderer-software"),
        );
        caps.set(Capability::GpuRenderer, cfg!(feature = "renderer-gpu"));
        caps.set(Capability::Text, cfg!(feature = "text"));
        caps.set(Capability::ImagePng, cfg!(feature = "image-png"));
        caps.set(Capability::ImageJpeg, cfg!(feature = "image-jpeg"));
        caps.set(Capability::ImageSvg, cfg!(feature = "image-svg"));
        caps.set(Capability::ImageGif, cfg!(feature = "image-gif"));
        caps.set(Capability::ImageWebp, cfg!(feature = "image-webp"));
        caps.set(Capability::Animation, cfg!(feature = "animation"));
        caps.set(Capability::ControlIpc, cfg!(feature = "control-ipc"));
        caps.set(Capability::PipeWire, cfg!(feature = "pipewire"));
        caps.set(Capability::PulseAudio, cfg!(feature = "pulseaudio"));
        caps.set(Capability::Alsa, cfg!(feature = "alsa"));
        caps.set(
            Capability::AudioCapture,
            cfg!(any(
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa"
            )),
        );
        caps.set(
            Capability::AudioPlayback,
            cfg!(any(
                feature = "audio-playback",
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa"
            )),
        );
        caps.set(Capability::Dbus, cfg!(feature = "dbus"));
        caps.set(Capability::Pam, cfg!(feature = "pam"));
        caps.set(Capability::Accessibility, cfg!(feature = "accessibility"));
        caps
    }

    fn subscribe<M: 'static>(
        map: impl Fn(Capabilities) -> M + 'static,
    ) -> crate::subscription::Subscription<M> {
        crate::subscription::Subscription {
            spec: crate::subscription::SubscriptionSpec::Capabilities {
                map: crate::arena::FrameSharedFn::new(map),
            },
        }
    }
}
