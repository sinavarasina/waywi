//! Consolidated headless integration tests for `waywi-control`.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use waywi_control::{
    ControlRequest, ControlSocketRegistration, MAX_CONTROL_CMD_BYTES, resolve_socket_path,
    send_command, send_command_with_reply,
};

#[test]
fn socket_path_resolution_and_oversized_command_rejection() {
    let resolved = resolve_socket_path(Path::new("waywi-test-app"));
    assert!(resolved.is_absolute());
    assert_eq!(
        resolved.file_name().and_then(|s| s.to_str()),
        Some("waywi-test-app.sock")
    );

    let explicit = Path::new("/tmp/custom-ctrl.sock");
    assert_eq!(resolve_socket_path(explicit), explicit);

    let huge = "a".repeat(MAX_CONTROL_CMD_BYTES + 1);
    assert!(send_command(explicit, &huge).is_err());
    assert!(send_command_with_reply(explicit, &huge, Duration::from_millis(50)).is_err());
}

#[test]
fn end_to_end_request_and_reply_roundtrip_without_sleep() {
    let dir = std::env::temp_dir().join(format!("waywi-ctrl-int-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("roundtrip.sock");

    let mut el: calloop::EventLoop<'static, ()> =
        calloop::EventLoop::try_new().expect("create calloop");
    let lh = el.handle();

    let inbox: Rc<RefCell<Vec<ControlRequest>>> = Rc::new(RefCell::new(Vec::new()));
    let inbox_cb = Rc::clone(&inbox);
    let reg = ControlSocketRegistration::bind_and_insert(path.clone(), &lh, move |reqs| {
        inbox_cb.borrow_mut().extend(reqs);
    })
    .expect("bind control socket");

    let p = path;
    let cli =
        std::thread::spawn(move || send_command_with_reply(&p, "ping", Duration::from_secs(1)));

    let deadline = Instant::now() + Duration::from_millis(300);
    while inbox.borrow().is_empty() && Instant::now() < deadline {
        el.dispatch(Some(Duration::from_millis(10)), &mut ())
            .expect("dispatch");
    }
    let req = inbox.borrow_mut().remove(0);
    assert_eq!(req.command(), "ping");
    assert!(req.reply("pong"));

    let reply = cli.join().expect("client joined").expect("reply received");
    assert_eq!(reply, "pong");

    reg.remove(&lh);
    let _removed = std::fs::remove_dir(&dir);
}
