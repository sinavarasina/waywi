//! Consolidated headless integration tests for `waywi-wayland` using an in-process mock
//! Wayland server (`wayland-server`) with deterministic polling.

use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wayland_client::Connection;
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::{wl_compositor, wl_shm};
use wayland_server::{Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New};
use waywi_core::capabilities::Capability;
use waywi_wayland::{WaylandState, boxed_display_owner};

struct MockClient;
impl ClientData for MockClient {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

struct MockServer;

impl GlobalDispatch<wl_compositor::WlCompositor, ()> for MockServer {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        res: New<wl_compositor::WlCompositor>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(res, ());
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for MockServer {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<wl_shm::WlShm, ()> for MockServer {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        res: New<wl_shm::WlShm>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let shm = init.init(res, ());
        shm.format(wl_shm::Format::Argb8888);
    }
}

impl Dispatch<wl_shm::WlShm, ()> for MockServer {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_shm::WlShm,
        _: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

#[test]
fn wayland_state_connects_reports_wayland_only_capabilities_and_exposes_display_owner() {
    let (srv_sock, cli_sock) = UnixStream::pair().expect("create socketpair");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let srv = std::thread::spawn(move || {
        let mut display: Display<MockServer> = Display::new().expect("create mock display");
        let mut dh = display.handle();
        dh.create_global::<MockServer, wl_compositor::WlCompositor, _>(4, ());
        dh.create_global::<MockServer, wl_shm::WlShm, _>(1, ());
        dh.insert_client(srv_sock, Arc::new(MockClient))
            .expect("insert mock client");
        let mut state = MockServer;
        while !stop_srv.load(Ordering::Relaxed) {
            let poll_fd = display.backend().poll_fd();
            let mut fds = [rustix::event::PollFd::new(
                &poll_fd,
                rustix::event::PollFlags::IN,
            )];
            let timeout = rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: 10_000_000,
            };
            if rustix::event::poll(&mut fds, Some(&timeout)).is_ok() {
                let _disp = display.dispatch_clients(&mut state);
                let _flush = display.flush_clients();
            }
        }
    });

    let conn = Connection::from_socket(cli_sock).expect("connect client");
    let owner = boxed_display_owner(&conn);
    // On pure-Rust backend (`!wayland-system`), raw C display pointer is honestly `None`.
    #[cfg(not(feature = "wayland-system"))]
    assert!(owner.wayland_display_ptr().is_none());
    let _dbg = format!("{owner:?}");

    let (state, _queue, _qh) = WaylandState::init(&conn).expect("init WaylandState");
    let caps = state.wayland_capabilities();
    assert!(caps.has(Capability::Wayland));
    assert!(!caps.has(Capability::LayerShell));
    assert!(!caps.has(Capability::PipeWire));
    assert!(!caps.has(Capability::Dbus));

    drop(state);
    stop.store(true, Ordering::Relaxed);
    srv.join().expect("mock server joined cleanly");
}
