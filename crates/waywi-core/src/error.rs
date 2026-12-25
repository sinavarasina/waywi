//! Compact boxed error hierarchy preserving `std::error::Error::source()` without exposing
//! third-party error types.

use std::borrow::Cow;
use std::fmt;
use std::io;

use crate::capabilities::Capability;

/// Convenience result alias used across all `waywi` crates.
pub type Result<T> = std::result::Result<T, Error>;

/// Ergonomic alias for [`Error`].
pub type WaywiError = Error;

/// Broad programmatic error classification matching `waywi`'s error-handling policy.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// A protocol, output, file, or service is absent.
    NotAvailable,
    /// The active backend or build features cannot implement the requested operation.
    NotSupported,
    /// A service is temporarily unreachable and may recover later.
    TemporarilyUnavailable,
    /// The operation was rejected due to permissions or compositor policy.
    PermissionDenied,
    /// The backend or service returned an operational error.
    OperationFailed,
    /// The caller invoked an operation in an invalid lifecycle state or with invalid parameters.
    InvalidState,
    /// An operation did not complete within its deadline.
    Timeout,
    /// The runtime is shutting down.
    Shutdown,
}

/// Originating subsystem domain for an [`Error`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorDomain {
    /// Wayland display connection or protocol transport.
    Wayland,
    /// Surface creation, configuration, or presentation.
    Surface,
    /// Software or GPU rendering.
    Render,
    /// Image, font, or media asset decoding.
    Asset,
    /// System telemetry or desktop service provider.
    Provider,
    /// Compositor or local control IPC.
    Ipc,
    /// D-Bus connection, method invocation, or signal watcher.
    Dbus,
    /// Audio mixer, capture, or playback backend.
    Audio,
    /// Geometry, bounds, or coordinate validation.
    Geometry,
    /// Application runtime or lifecycle state.
    Runtime,
    /// Underlying operating-system I/O.
    Io,
    /// Application-defined custom error.
    Custom,
}

type BoxedSource = Box<dyn std::error::Error + Send + Sync + 'static>;

#[derive(Debug)]
struct ErrorInner {
    kind: ErrorKind,
    domain: ErrorDomain,
    capability: Option<Capability>,
    context: Cow<'static, str>,
    source: Option<BoxedSource>,
}

/// Compact boxed error returned by `waywi` runtime, asset, rendering, and integration APIs.
///
/// Keeps `Result<T, Error>` small on the happy path (`size_of::<Error>() <= 16`) while preserving
/// structured [`ErrorKind`], [`ErrorDomain`], optional [`Capability`], and the full causal chain
/// via [`std::error::Error::source`].
#[derive(Debug)]
pub struct Error {
    inner: Box<ErrorInner>,
}

const _: () = {
    assert!(size_of::<Error>() <= 16);
};

impl Error {
    /// Constructs a structured error without an underlying cause.
    #[must_use]
    pub fn new(
        kind: ErrorKind,
        domain: ErrorDomain,
        context: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            inner: Box::new(ErrorInner {
                kind,
                domain,
                capability: None,
                context: context.into(),
                source: None,
            }),
        }
    }

    /// Constructs a structured error preserving an underlying `source` error chain.
    #[must_use]
    pub fn with_source(
        kind: ErrorKind,
        domain: ErrorDomain,
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Box::new(ErrorInner {
                kind,
                domain,
                capability: None,
                context: context.into(),
                source: Some(Box::new(source)),
            }),
        }
    }

    /// Returns the coarse [`ErrorKind`] for programmatic handling.
    #[inline]
    #[must_use]
    pub fn kind(&self) -> ErrorKind {
        self.inner.kind
    }

    /// Returns the originating [`ErrorDomain`].
    #[inline]
    #[must_use]
    pub fn domain(&self) -> ErrorDomain {
        self.inner.domain
    }

    /// Returns the missing [`Capability`] if this error is an unsupported-capability failure.
    #[inline]
    #[must_use]
    pub fn capability(&self) -> Option<Capability> {
        self.inner.capability
    }

    /// Returns the human-readable context message attached to this error.
    #[inline]
    #[must_use]
    pub fn context(&self) -> &str {
        self.inner.context.as_ref()
    }

    /// Returns `true` when this error represents a clean runtime shutdown.
    #[inline]
    #[must_use]
    pub fn is_shutdown(&self) -> bool {
        self.inner.kind == ErrorKind::Shutdown
    }

    /// Returns a reference to the underlying [`io::Error`] if one is stored as the direct source.
    #[must_use]
    pub fn io_source(&self) -> Option<&io::Error> {
        self.inner
            .source
            .as_deref()
            .and_then(|s| s.downcast_ref::<io::Error>())
    }

    // ---- Domain constructors ----

    #[must_use]
    pub fn wayland_connection(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::NotAvailable, ErrorDomain::Wayland, context)
    }

    #[must_use]
    pub fn wayland_connection_source(
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::with_source(
            ErrorKind::NotAvailable,
            ErrorDomain::Wayland,
            context,
            source,
        )
    }

    #[must_use]
    pub fn unsupported_capability(cap: Capability) -> Self {
        Self {
            inner: Box::new(ErrorInner {
                kind: ErrorKind::NotSupported,
                domain: ErrorDomain::Runtime,
                capability: Some(cap),
                context: Cow::Owned(format!("unsupported capability: {cap:?}")),
                source: None,
            }),
        }
    }

    #[must_use]
    pub fn output_unavailable(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::NotAvailable, ErrorDomain::Wayland, context)
    }

    #[must_use]
    pub fn surface(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::OperationFailed, ErrorDomain::Surface, context)
    }

    #[must_use]
    pub fn surface_source(
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::with_source(
            ErrorKind::OperationFailed,
            ErrorDomain::Surface,
            context,
            source,
        )
    }

    #[must_use]
    pub fn render(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::OperationFailed, ErrorDomain::Render, context)
    }

    #[must_use]
    pub fn render_source(
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::with_source(
            ErrorKind::OperationFailed,
            ErrorDomain::Render,
            context,
            source,
        )
    }

    #[must_use]
    pub fn asset_decode(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::OperationFailed, ErrorDomain::Asset, context)
    }

    #[must_use]
    pub fn asset_decode_source(
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::with_source(
            ErrorKind::OperationFailed,
            ErrorDomain::Asset,
            context,
            source,
        )
    }

    #[must_use]
    pub fn unsupported_asset_format(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::NotSupported, ErrorDomain::Asset, context)
    }

    #[must_use]
    pub fn provider_unavailable(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::NotAvailable, ErrorDomain::Provider, context)
    }

    #[must_use]
    pub fn permission_denied(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::PermissionDenied, ErrorDomain::Provider, context)
    }

    #[must_use]
    pub fn ipc(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::OperationFailed, ErrorDomain::Ipc, context)
    }

    #[must_use]
    pub fn ipc_source(
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::with_source(
            ErrorKind::OperationFailed,
            ErrorDomain::Ipc,
            context,
            source,
        )
    }

    #[must_use]
    pub fn dbus(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::OperationFailed, ErrorDomain::Dbus, context)
    }

    #[must_use]
    pub fn dbus_source(
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::with_source(
            ErrorKind::OperationFailed,
            ErrorDomain::Dbus,
            context,
            source,
        )
    }

    #[must_use]
    pub fn audio(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::OperationFailed, ErrorDomain::Audio, context)
    }

    #[must_use]
    pub fn audio_source(
        context: impl Into<Cow<'static, str>>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::with_source(
            ErrorKind::OperationFailed,
            ErrorDomain::Audio,
            context,
            source,
        )
    }

    #[must_use]
    pub fn invalid_geometry(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::InvalidState, ErrorDomain::Geometry, context)
    }

    #[must_use]
    pub fn invalid_state(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::InvalidState, ErrorDomain::Runtime, context)
    }

    #[must_use]
    pub fn timeout(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::Timeout, ErrorDomain::Runtime, context)
    }

    #[must_use]
    pub fn io(err: io::Error) -> Self {
        let kind = classify_io_kind(err.kind());
        Self {
            inner: Box::new(ErrorInner {
                kind,
                domain: ErrorDomain::Io,
                capability: None,
                context: Cow::Borrowed("I/O error"),
                source: Some(Box::new(err)),
            }),
        }
    }

    #[must_use]
    pub fn shutdown() -> Self {
        Self::new(
            ErrorKind::Shutdown,
            ErrorDomain::Runtime,
            "runtime shut down",
        )
    }

    #[must_use]
    pub fn custom(context: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::OperationFailed, ErrorDomain::Custom, context)
    }
}

const fn classify_io_kind(kind: io::ErrorKind) -> ErrorKind {
    match kind {
        io::ErrorKind::NotFound => ErrorKind::NotAvailable,
        io::ErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
        io::ErrorKind::TimedOut => ErrorKind::Timeout,
        io::ErrorKind::WouldBlock
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::Interrupted => ErrorKind::TemporarilyUnavailable,
        _ => ErrorKind::OperationFailed,
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.inner.capability.is_some()
            || self.inner.domain == ErrorDomain::Custom
            || self.inner.kind == ErrorKind::Shutdown
        {
            f.write_str(&self.inner.context)?;
        } else {
            let prefix = match self.inner.domain {
                ErrorDomain::Wayland => "Wayland error",
                ErrorDomain::Surface => "surface error",
                ErrorDomain::Render => "render error",
                ErrorDomain::Asset => "asset error",
                ErrorDomain::Provider => "provider error",
                ErrorDomain::Ipc => "IPC error",
                ErrorDomain::Dbus => "D-Bus error",
                ErrorDomain::Audio => "audio error",
                ErrorDomain::Geometry => "invalid geometry",
                ErrorDomain::Runtime => "runtime error",
                ErrorDomain::Io => "I/O error",
                ErrorDomain::Custom => "",
            };
            if self.inner.domain == ErrorDomain::Io && self.inner.context == "I/O error" {
                f.write_str(prefix)?;
            } else {
                write!(f, "{prefix}: {}", self.inner.context)?;
            }
        }
        if let Some(ref src) = self.inner.source {
            write!(f, ": {src}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.inner
            .source
            .as_deref()
            .map(|s| s as &(dyn std::error::Error + 'static))
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::io(value)
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as StdError;

    use super::*;

    #[test]
    fn error_is_compact_and_preserves_source_chain() {
        assert!(size_of::<Error>() <= 16);
        let root = io::Error::new(io::ErrorKind::PermissionDenied, "denied");
        let err = Error::dbus_source("connect system bus", root);
        assert_eq!(err.kind(), ErrorKind::OperationFailed);
        assert_eq!(err.domain(), ErrorDomain::Dbus);
        assert!(err.source().is_some());
        assert!(err.to_string().contains("connect system bus"));
        assert!(err.to_string().contains("denied"));

        let io_err = Error::from(io::Error::new(io::ErrorKind::NotFound, "missing"));
        assert_eq!(io_err.kind(), ErrorKind::NotAvailable);
        assert_eq!(
            io_err.io_source().map(io::Error::kind),
            Some(io::ErrorKind::NotFound)
        );
    }

    #[test]
    fn unsupported_capability_preserves_capability_and_kind() {
        let err = Error::unsupported_capability(Capability::GpuRenderer);
        assert_eq!(err.kind(), ErrorKind::NotSupported);
        assert_eq!(err.capability(), Some(Capability::GpuRenderer));
    }
}
