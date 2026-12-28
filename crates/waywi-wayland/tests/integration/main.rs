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

#[cfg(feature = "idle-notify")]
#[test]
fn multi_seat_idle_watch_aggregates_all_idle_and_handles_seat_hotplug() {
    use std::collections::HashMap;
    use std::sync::mpsc;
    use std::time::Duration;

    use wayland_protocols::ext::idle_notify::v1::server::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::{self, ExtIdleNotifierV1},
    };
    use wayland_server::backend::GlobalId;
    use wayland_server::protocol::wl_seat;
    use waywi_wayland::WaylandEvent;

    enum ServerCmd {
        SendIdled { seat_tag: u32 },
        SendResumed { seat_tag: u32 },
        RemoveSeat { seat_tag: u32 },
        AddSeat { seat_tag: u32 },
        Stop,
    }

    struct IdleMockServer {
        seat_globals: HashMap<u32, GlobalId>,
        seat_tag_by_res: HashMap<wayland_server::backend::ObjectId, u32>,
        notifications: HashMap<u32, ExtIdleNotificationV1>,
    }

    impl GlobalDispatch<wl_compositor::WlCompositor, ()> for IdleMockServer {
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

    impl Dispatch<wl_compositor::WlCompositor, ()> for IdleMockServer {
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

    impl GlobalDispatch<wl_shm::WlShm, ()> for IdleMockServer {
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

    impl Dispatch<wl_shm::WlShm, ()> for IdleMockServer {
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

    impl GlobalDispatch<wl_seat::WlSeat, u32> for IdleMockServer {
        fn bind(
            state: &mut Self,
            _: &DisplayHandle,
            _: &Client,
            res: New<wl_seat::WlSeat>,
            seat_tag: &u32,
            init: &mut DataInit<'_, Self>,
        ) {
            let seat = init.init(res, *seat_tag);
            seat.name(format!("seat-{seat_tag}"));
            seat.capabilities(wl_seat::Capability::empty());
            state
                .seat_tag_by_res
                .insert(wayland_server::Resource::id(&seat), *seat_tag);
        }
    }

    impl Dispatch<wl_seat::WlSeat, u32> for IdleMockServer {
        fn request(
            _: &mut Self,
            _: &Client,
            _: &wl_seat::WlSeat,
            _: wl_seat::Request,
            _: &u32,
            _: &DisplayHandle,
            _: &mut DataInit<'_, Self>,
        ) {
        }
    }

    impl GlobalDispatch<ExtIdleNotifierV1, ()> for IdleMockServer {
        fn bind(
            _: &mut Self,
            _: &DisplayHandle,
            _: &Client,
            res: New<ExtIdleNotifierV1>,
            _: &(),
            init: &mut DataInit<'_, Self>,
        ) {
            init.init(res, ());
        }
    }

    impl Dispatch<ExtIdleNotifierV1, ()> for IdleMockServer {
        fn request(
            state: &mut Self,
            _: &Client,
            _: &ExtIdleNotifierV1,
            req: ext_idle_notifier_v1::Request,
            _: &(),
            _: &DisplayHandle,
            init: &mut DataInit<'_, Self>,
        ) {
            match req {
                ext_idle_notifier_v1::Request::GetIdleNotification { id, seat, .. }
                | ext_idle_notifier_v1::Request::GetInputIdleNotification { id, seat, .. } => {
                    let seat_tag = state
                        .seat_tag_by_res
                        .get(&wayland_server::Resource::id(&seat))
                        .copied()
                        .unwrap_or(0);
                    let notif = init.init(id, seat_tag);
                    state.notifications.insert(seat_tag, notif);
                }
                _ => {}
            }
        }
    }

    impl Dispatch<ExtIdleNotificationV1, u32> for IdleMockServer {
        fn request(
            state: &mut Self,
            _: &Client,
            _: &ExtIdleNotificationV1,
            req: ext_idle_notification_v1::Request,
            seat_tag: &u32,
            _: &DisplayHandle,
            _: &mut DataInit<'_, Self>,
        ) {
            if matches!(req, ext_idle_notification_v1::Request::Destroy) {
                state.notifications.remove(seat_tag);
            }
        }
    }

    let (srv_sock, cli_sock) = UnixStream::pair().expect("create socketpair");
    let (cmd_tx, cmd_rx) = mpsc::channel::<(ServerCmd, mpsc::Sender<()>)>();

    let srv = std::thread::spawn(move || {
        let mut display: Display<IdleMockServer> = Display::new().expect("create mock display");
        let mut dh = display.handle();
        dh.create_global::<IdleMockServer, wl_compositor::WlCompositor, _>(4, ());
        dh.create_global::<IdleMockServer, wl_shm::WlShm, _>(1, ());
        dh.create_global::<IdleMockServer, ExtIdleNotifierV1, _>(2, ());
        let g1 = dh.create_global::<IdleMockServer, wl_seat::WlSeat, _>(7, 1);
        let g2 = dh.create_global::<IdleMockServer, wl_seat::WlSeat, _>(7, 2);
        dh.insert_client(srv_sock, Arc::new(MockClient))
            .expect("insert mock client");

        let mut state = IdleMockServer {
            seat_globals: HashMap::from([(1, g1), (2, g2)]),
            seat_tag_by_res: HashMap::new(),
            notifications: HashMap::new(),
        };

        loop {
            while let Ok((cmd, ack)) = cmd_rx.try_recv() {
                match cmd {
                    ServerCmd::SendIdled { seat_tag } => {
                        if let Some(n) = state.notifications.get(&seat_tag) {
                            n.idled();
                        }
                        let _ = display.flush_clients();
                        let _ = ack.send(());
                    }
                    ServerCmd::SendResumed { seat_tag } => {
                        if let Some(n) = state.notifications.get(&seat_tag) {
                            n.resumed();
                        }
                        let _ = display.flush_clients();
                        let _ = ack.send(());
                    }
                    ServerCmd::RemoveSeat { seat_tag } => {
                        if let Some(gid) = state.seat_globals.remove(&seat_tag) {
                            dh.remove_global::<IdleMockServer>(gid);
                        }
                        let _ = display.flush_clients();
                        let _ = ack.send(());
                    }
                    ServerCmd::AddSeat { seat_tag } => {
                        let gid =
                            dh.create_global::<IdleMockServer, wl_seat::WlSeat, _>(7, seat_tag);
                        state.seat_globals.insert(seat_tag, gid);
                        let _ = display.flush_clients();
                        let _ = ack.send(());
                    }
                    ServerCmd::Stop => {
                        let _ = ack.send(());
                        return;
                    }
                }
            }

            let poll_fd = display.backend().poll_fd();
            let mut fds = [rustix::event::PollFd::new(
                &poll_fd,
                rustix::event::PollFlags::IN,
            )];
            let timeout = rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: 2_000_000,
            };
            if rustix::event::poll(&mut fds, Some(&timeout)).is_ok() {
                let _ = display.dispatch_clients(&mut state);
                let _ = display.flush_clients();
            }
        }
    });

    let send_cmd = |cmd: ServerCmd| {
        let (ack_tx, ack_rx) = mpsc::channel();
        cmd_tx
            .send((cmd, ack_tx))
            .expect("send command to mock server");
        ack_rx.recv().expect("server acknowledged command");
    };

    let drain_idle_events = |state: &mut WaylandState| -> Vec<bool> {
        let mut out = Vec::new();
        while let Some(ev) = state.events.pop_front() {
            if let WaylandEvent::Idle { idle, .. } = ev {
                out.push(idle);
            }
        }
        out
    };

    let conn = Connection::from_socket(cli_sock).expect("connect client");
    let (mut state, mut queue, qh) = WaylandState::init(&conn).expect("init WaylandState");

    let timeout = Duration::from_secs(60);
    state.sync_idle_watches(&[(timeout, false)], &qh);
    queue
        .roundtrip(&mut state)
        .expect("sync notifications roundtrip");
    assert!(drain_idle_events(&mut state).is_empty());

    // Seat 1 idles while seat 2 is still active -> no Idled event yet.
    send_cmd(ServerCmd::SendIdled { seat_tag: 1 });
    queue.roundtrip(&mut state).expect("roundtrip seat 1 idle");
    assert!(drain_idle_events(&mut state).is_empty());

    // Seat 2 idles -> all seats idle -> Idled emitted once.
    send_cmd(ServerCmd::SendIdled { seat_tag: 2 });
    queue.roundtrip(&mut state).expect("roundtrip seat 2 idle");
    assert_eq!(drain_idle_events(&mut state), vec![true]);

    // Seat 1 resumes -> Resumed emitted immediately.
    send_cmd(ServerCmd::SendResumed { seat_tag: 1 });
    queue
        .roundtrip(&mut state)
        .expect("roundtrip seat 1 resume");
    assert_eq!(drain_idle_events(&mut state), vec![false]);

    // Seat 2 resumes later -> already active -> no duplicate Resumed.
    send_cmd(ServerCmd::SendResumed { seat_tag: 2 });
    queue
        .roundtrip(&mut state)
        .expect("roundtrip seat 2 resume");
    assert!(drain_idle_events(&mut state).is_empty());

    // Seat 1 idles again, then seat 2 is unplugged -> remaining seat 1 is idle -> Idled emitted!
    send_cmd(ServerCmd::SendIdled { seat_tag: 1 });
    queue
        .roundtrip(&mut state)
        .expect("roundtrip seat 1 idle again");
    assert!(drain_idle_events(&mut state).is_empty());

    send_cmd(ServerCmd::RemoveSeat { seat_tag: 2 });
    queue
        .roundtrip(&mut state)
        .expect("roundtrip seat 2 removal");
    assert_eq!(drain_idle_events(&mut state), vec![true]);

    // Hotplugging a new active seat 3 while idle -> automatically attaches watch & emits Resumed!
    send_cmd(ServerCmd::AddSeat { seat_tag: 3 });
    queue
        .roundtrip(&mut state)
        .expect("roundtrip seat 3 hotplug");
    queue.roundtrip(&mut state).expect("roundtrip seat 3 bind");
    assert_eq!(drain_idle_events(&mut state), vec![false]);

    drop(state);
    send_cmd(ServerCmd::Stop);
    srv.join().expect("mock server joined cleanly");
}
