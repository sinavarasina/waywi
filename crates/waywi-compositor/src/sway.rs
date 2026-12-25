//! Sway / i3 native IPC client, data models, and zero-polling event listener.

pub mod client;
pub mod stream;
pub mod types;

pub use self::client::SwayClient;
pub use self::stream::SwayListenerHandle;
pub use self::types::{SwayEvent, SwayOutput, SwayVersion, SwayWorkspace};
