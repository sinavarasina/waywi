//! PipeWire mainloop lifecycle, registry listeners, and reconnect loop.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use pipewire as pw;
use pw::channel as pw_channel;
use pw::device::{Device, DeviceChangeMask};
use pw::metadata::Metadata;
use pw::node::{Node, NodeState};
use pw::proxy::{ProxyListener, ProxyT};
use pw::spa;
use pw::types::ObjectType;
use spa::param::ParamType;
use spa::sys as spa_sys;

use crate::backend::{AudioCommand, SharedAudioState, StreamMetadata};
use crate::types::{AudioDirection, AudioEvent};

use super::pod::{parse_profile_pod, parse_props_pod, parse_route_pod};
use super::state::{
    AudioNodeRecord, DeviceCardRecord, DeviceRouteRecord, WorkerState, classify_media_class,
};

pub(crate) fn run_worker_loop(
    shared: Arc<Mutex<SharedAudioState>>,
    stop_flag: Arc<AtomicBool>,
    stop_cv: Arc<(Mutex<bool>, Condvar)>,
    rx_slot: &mut Option<pw_channel::Receiver<AudioCommand>>,
    sender_slot: &Arc<Mutex<Option<pw_channel::Sender<AudioCommand>>>>,
) {
    let mut backoff = Duration::from_millis(500);
    let mut ever_connected = false;
    let mut first_rx = rx_slot.take();

    while !stop_flag.load(Ordering::Acquire) {
        let rx = match first_rx.take() {
            Some(r) => r,
            None => {
                let (new_tx, new_rx) = pw_channel::channel::<AudioCommand>();
                if let Ok(mut guard) = sender_slot.lock() {
                    *guard = Some(new_tx);
                }
                new_rx
            }
        };

        let result = run_single_pw_session(&shared, &stop_flag, rx, &mut ever_connected);
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        if let Ok(mut guard) = shared.lock()
            && guard.connected
        {
            guard.connected = false;
            guard.push_event(AudioEvent::BackendDisconnected);
        }

        if result.is_ok() {
            backoff = Duration::from_millis(500);
        } else {
            backoff = (backoff * 2).min(Duration::from_secs(5));
        }

        let guard = stop_cv.0.lock().unwrap_or_else(|e| e.into_inner());
        if *guard || stop_flag.load(Ordering::Acquire) {
            break;
        }
        let _ = stop_cv.1.wait_timeout_while(guard, backoff, |stopped| {
            !*stopped && !stop_flag.load(Ordering::Acquire)
        });
    }
}

fn run_single_pw_session(
    shared: &Arc<Mutex<SharedAudioState>>,
    stop_flag: &Arc<AtomicBool>,
    rx: pw_channel::Receiver<AudioCommand>,
    ever_connected: &mut bool,
) -> std::result::Result<(), ()> {
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(|_| ())?;
    let context = pw::context::ContextRc::new(&main_loop, None).map_err(|_| ())?;
    let core = context.connect_rc(None).map_err(|_| ())?;
    let registry = core.get_registry_rc().map_err(|_| ())?;

    {
        if let Ok(mut guard) = shared.lock() {
            guard.connected = true;
            if *ever_connected {
                guard.push_event(AudioEvent::BackendReconnected);
            }
            *ever_connected = true;
        }
    }

    let state = Rc::new(RefCell::new(WorkerState::default()));

    let main_loop_weak = main_loop.downgrade();
    let stop_check = Arc::clone(stop_flag);
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _seq, _res, _msg| {
            if (id == 0 || stop_check.load(Ordering::Acquire))
                && let Some(ml) = main_loop_weak.upgrade()
            {
                ml.quit();
            }
        })
        .register();

    let state_cmd = Rc::clone(&state);
    let shared_cmd = Arc::clone(shared);
    let main_loop_cmd = main_loop.downgrade();
    let _cmd_rx = rx.attach(main_loop.loop_(), move |cmd| match cmd {
        AudioCommand::SetVolume(target, level) => {
            state_cmd.borrow_mut().apply_target_volume(target, level);
        }
        AudioCommand::AdjustVolume(target, delta) => {
            state_cmd
                .borrow_mut()
                .apply_target_adjust_volume(target, delta);
        }
        AudioCommand::SetBalance(target, balance) => {
            state_cmd.borrow_mut().apply_target_balance(target, balance);
        }
        AudioCommand::SetChannelVolumes(target, vols) => {
            state_cmd
                .borrow_mut()
                .apply_target_channel_volumes(target, &vols);
        }
        AudioCommand::SetMute(target, muted) => {
            state_cmd
                .borrow_mut()
                .apply_target_mute(target, Some(muted));
        }
        AudioCommand::ToggleMute(target) => {
            state_cmd.borrow_mut().apply_target_mute(target, None);
        }
        AudioCommand::SetDefaultDevice(dir, id) => {
            state_cmd.borrow().select_default_node(dir, id);
        }
        AudioCommand::MoveStream(dir, stream_id, device_id) => {
            state_cmd
                .borrow_mut()
                .move_stream(dir, stream_id, device_id, &shared_cmd);
        }
        AudioCommand::SetPort(target, port_name) => {
            state_cmd.borrow().select_port(target, &port_name);
        }
        AudioCommand::SetCardProfile(card_id, profile_name) => {
            state_cmd
                .borrow()
                .select_card_profile(card_id, &profile_name);
        }
        AudioCommand::Shutdown => {
            if let Some(ml) = main_loop_cmd.upgrade() {
                ml.quit();
            }
        }
    });

    let registry_weak = registry.downgrade();
    let state_global = Rc::clone(&state);
    let shared_global = Arc::clone(shared);

    let state_remove = Rc::clone(&state);
    let shared_remove = Arc::clone(shared);

    let _reg_listener = registry
        .add_listener_local()
        .global(move |obj| {
            let Some(registry) = registry_weak.upgrade() else {
                return;
            };
            let Some(props) = obj.props else {
                return;
            };

            match obj.type_ {
                ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                    let Ok(metadata): std::result::Result<Metadata, _> = registry.bind(obj) else {
                        return;
                    };
                    let state_meta = Rc::clone(&state_global);
                    let shared_meta = Arc::clone(&shared_global);
                    let listener = metadata
                        .add_listener_local()
                        .property(move |_subject, key, _type, value| {
                            if let Some(k) = key {
                                let mut st = state_meta.borrow_mut();
                                if st.update_default_metadata(k, value) {
                                    st.publish_if_changed(&shared_meta);
                                }
                            }
                            0
                        })
                        .register();
                    let obj_id = obj.id;
                    let mut st = state_global.borrow_mut();
                    st.default_metadata = Some((obj_id, metadata));
                    st.listeners
                        .entry(obj_id)
                        .or_default()
                        .push(Box::new(listener));
                }
                ObjectType::Device => {
                    let Ok(device): std::result::Result<Device, _> = registry.bind(obj) else {
                        return;
                    };
                    let id = obj.id;
                    let is_audio_card = props.get("media.class") == Some("Audio/Device");
                    if is_audio_card {
                        let card_name = props.get("device.name").unwrap_or("unknown").to_owned();
                        let card_desc = props
                            .get("device.description")
                            .or_else(|| props.get("device.nick"))
                            .unwrap_or(&card_name)
                            .to_owned();
                        state_global.borrow_mut().device_cards.insert(
                            id,
                            DeviceCardRecord {
                                id,
                                name: card_name,
                                description: card_desc,
                                ..DeviceCardRecord::default()
                            },
                        );
                    }
                    let device = Rc::new(device);
                    let dev_info_weak = Rc::downgrade(&device);
                    let state_info = Rc::clone(&state_global);
                    let state_dev = Rc::clone(&state_global);
                    let shared_dev = Arc::clone(&shared_global);
                    let listener = device
                        .add_listener_local()
                        .info(move |info| {
                            if !info.change_mask().contains(DeviceChangeMask::PARAMS) {
                                return;
                            }
                            let find_flags = |param_type: ParamType| {
                                info.params()
                                    .iter()
                                    .find(|p| p.id() == param_type)
                                    .map(spa::param::ParamInfo::flags)
                            };
                            let route_flags = find_flags(ParamType::Route);
                            let enum_route_flags = find_flags(ParamType::EnumRoute);
                            let profile_flags = find_flags(ParamType::Profile);
                            let enum_profile_flags = find_flags(ParamType::EnumProfile);
                            let (enum_route, (enum_er, enum_prof, enum_ep)) = {
                                let mut st = state_info.borrow_mut();
                                let r = st.on_device_route_params_info(id, route_flags);
                                let c = st.on_device_card_params_info(
                                    id,
                                    enum_route_flags,
                                    profile_flags,
                                    enum_profile_flags,
                                );
                                (r, c)
                            };
                            if let Some(dev) = dev_info_weak.upgrade() {
                                if enum_ep {
                                    dev.enum_params(0, Some(ParamType::EnumProfile), 0, u32::MAX);
                                }
                                if enum_prof {
                                    dev.enum_params(0, Some(ParamType::Profile), 0, u32::MAX);
                                }
                                if enum_er {
                                    dev.enum_params(0, Some(ParamType::EnumRoute), 0, u32::MAX);
                                }
                                if enum_route {
                                    dev.enum_params(0, Some(ParamType::Route), 0, u32::MAX);
                                }
                            }
                        })
                        .param(move |seq, param_id, _index, _next, param| {
                            let Some(pod) = param else {
                                return;
                            };
                            if param_id == ParamType::EnumRoute {
                                let Some(route) = parse_route_pod(pod.as_bytes()) else {
                                    return;
                                };
                                let mut st = state_dev.borrow_mut();
                                if st.record_device_enum_route(id, seq, route) {
                                    st.publish_if_changed(&shared_dev);
                                }
                                return;
                            }
                            if param_id == ParamType::Profile {
                                let Some(prof) = parse_profile_pod(pod.as_bytes()) else {
                                    return;
                                };
                                let mut st = state_dev.borrow_mut();
                                if st.record_device_profile(id, prof) {
                                    st.publish_if_changed(&shared_dev);
                                }
                                return;
                            }
                            if param_id == ParamType::EnumProfile {
                                let Some(prof) = parse_profile_pod(pod.as_bytes()) else {
                                    return;
                                };
                                let mut st = state_dev.borrow_mut();
                                if st.record_device_enum_profile(id, seq, prof) {
                                    st.publish_if_changed(&shared_dev);
                                }
                                return;
                            }
                            if param_id != ParamType::Route {
                                return;
                            }
                            let Some(route) = parse_route_pod(pod.as_bytes()) else {
                                return;
                            };
                            let Some(direction) = route.direction else {
                                return;
                            };
                            if direction != spa_sys::SPA_DIRECTION_OUTPUT
                                && direction != spa_sys::SPA_DIRECTION_INPUT
                            {
                                return;
                            }
                            let Some(route_dev) = route.device else {
                                return;
                            };
                            let mut st = state_dev.borrow_mut();
                            let route_rec = DeviceRouteRecord {
                                index: route.index,
                                device: route_dev,
                                name: route.name,
                                channels: route.channels,
                                volume: route.volume,
                                channel_volumes: route.channel_volumes,
                                channel_map: route.channel_map,
                                muted: route.muted,
                            };
                            if !st.record_device_route(id, seq, direction, route_rec.clone()) {
                                return;
                            }
                            let unique_dir_route = st
                                .device_routes
                                .keys()
                                .filter(|&&(d, dir, _)| d == id && dir == direction)
                                .count()
                                == 1;
                            let target_map = if direction == spa_sys::SPA_DIRECTION_INPUT {
                                &mut st.sources
                            } else {
                                &mut st.sinks
                            };
                            for node_rec in target_map.values_mut() {
                                if node_rec.device_id == Some(id)
                                    && (node_rec.card_profile_device == Some(route_dev)
                                        || (node_rec.card_profile_device.is_none()
                                            && unique_dir_route))
                                {
                                    let _ = node_rec.apply_route(&route_rec);
                                }
                            }
                            st.publish_if_changed(&shared_dev);
                        })
                        .register();

                    let state_removed = Rc::downgrade(&state_global);
                    let proxy_listener: ProxyListener = device
                        .upcast_ref()
                        .add_listener_local()
                        .removed(move || {
                            if let Some(st_rc) = state_removed.upgrade() {
                                let mut st = st_rc.borrow_mut();
                                let _ = st.remove_device_state(id);
                                st.listeners.remove(&id);
                            }
                        })
                        .register();

                    let mut st = state_global.borrow_mut();
                    st.devices.insert(id, device);
                    let entry = st.listeners.entry(id).or_default();
                    entry.push(Box::new(listener));
                    entry.push(Box::new(proxy_listener));
                }
                ObjectType::Node
                    if matches!(
                        props.get("media.class"),
                        Some("Audio/Sink" | "Audio/Source")
                    ) =>
                {
                    let direction = if props.get("media.class") == Some("Audio/Source") {
                        AudioDirection::Input
                    } else {
                        AudioDirection::Output
                    };
                    let Ok(node): std::result::Result<Node, _> = registry.bind(obj) else {
                        return;
                    };
                    let id = obj.id;
                    let name = props.get("node.name").unwrap_or("unknown").to_string();
                    let description = props
                        .get("node.description")
                        .or_else(|| props.get("node.nick"))
                        .unwrap_or(&name)
                        .to_string();
                    let device_id = props.get("device.id").and_then(|s| s.parse::<u32>().ok());
                    let card_profile_device = props
                        .get("card.profile.device")
                        .and_then(|s| s.parse::<i32>().ok());

                    {
                        let mut st = state_global.borrow_mut();
                        let mut rec = AudioNodeRecord::new(
                            id,
                            name,
                            description,
                            direction,
                            device_id,
                            card_profile_device,
                        );
                        if let Some(route) = st.find_route_for_node(&rec).cloned() {
                            rec.apply_route(&route);
                        }
                        st.node_map_mut(direction).insert(id, rec);
                        st.publish_if_changed(&shared_global);
                    }

                    let state_info = Rc::clone(&state_global);
                    let shared_info = Arc::clone(&shared_global);
                    let state_param = Rc::clone(&state_global);
                    let shared_param = Arc::clone(&shared_global);
                    let listener = node
                        .add_listener_local()
                        .info(move |info| {
                            let Some(info_props) = info.props() else {
                                return;
                            };
                            let dev_id = info_props
                                .get("device.id")
                                .and_then(|s| s.parse::<u32>().ok());
                            let card_dev = info_props
                                .get("card.profile.device")
                                .and_then(|s| s.parse::<i32>().ok());
                            if dev_id.is_none() && card_dev.is_none() {
                                return;
                            }
                            let mut st = state_info.borrow_mut();
                            let (eff_dev, eff_dir, eff_card) = {
                                let Some(rec) = st.node_map_mut(direction).get_mut(&id) else {
                                    return;
                                };
                                if dev_id.is_some() {
                                    rec.device_id = dev_id;
                                }
                                if card_dev.is_some() {
                                    rec.card_profile_device = card_dev;
                                }
                                (rec.device_id, rec.spa_direction(), rec.card_profile_device)
                            };
                            if let Some(route) = st.find_route(eff_dev, eff_dir, eff_card).cloned()
                                && let Some(rec) = st.node_map_mut(direction).get_mut(&id)
                            {
                                let _ = rec.apply_route(&route);
                            }
                            st.publish_if_changed(&shared_info);
                        })
                        .param(move |_seq, param_id, _index, _next, param| {
                            if param_id != ParamType::Props {
                                return;
                            }
                            let Some(pod) = param else {
                                return;
                            };
                            if let Some(props_parsed) = parse_props_pod(pod.as_bytes()) {
                                let mut st = state_param.borrow_mut();
                                let _ = st.apply_node_props(direction, id, props_parsed);
                                st.publish_if_changed(&shared_param);
                            }
                        })
                        .register();

                    node.subscribe_params(&[ParamType::Props]);
                    node.enum_params(0, Some(ParamType::Props), 0, u32::MAX);

                    let state_removed = Rc::downgrade(&state_global);
                    let proxy_listener: ProxyListener = node
                        .upcast_ref()
                        .add_listener_local()
                        .removed(move || {
                            if let Some(st_rc) = state_removed.upgrade() {
                                let mut st = st_rc.borrow_mut();
                                st.nodes.remove(&id);
                                st.listeners.remove(&id);
                            }
                        })
                        .register();

                    let mut st = state_global.borrow_mut();
                    st.nodes.insert(id, node);
                    let entry = st.listeners.entry(id).or_default();
                    entry.push(Box::new(listener));
                    entry.push(Box::new(proxy_listener));
                }
                ObjectType::Node
                    if classify_media_class(props.get("media.class").unwrap_or_default())
                        .is_some()
                        && !matches!(
                            props.get("node.name"),
                            Some("waywi-audio" | "waywi-capture")
                        ) =>
                {
                    let Some(direction) =
                        classify_media_class(props.get("media.class").unwrap_or_default())
                    else {
                        return;
                    };
                    let Ok(node): std::result::Result<Node, _> = registry.bind(obj) else {
                        return;
                    };
                    let id = obj.id;
                    let meta = StreamMetadata::extract(
                        Some(props.get("node.name").unwrap_or("stream")),
                        |k| props.get(k),
                    );
                    let target_id = parse_stream_target_id(props);

                    {
                        let mut st = state_global.borrow_mut();
                        st.insert_stream_record(id, direction, meta, target_id);
                        st.publish_if_changed(&shared_global);
                    }

                    let state_info = Rc::clone(&state_global);
                    let shared_info = Arc::clone(&shared_global);
                    let state_param = Rc::clone(&state_global);
                    let shared_param = Arc::clone(&shared_global);
                    let listener = node
                        .add_listener_local()
                        .info(move |info| {
                            let corked =
                                matches!(info.state(), NodeState::Suspended | NodeState::Idle);
                            let mut st = state_info.borrow_mut();
                            let Some(rec) = st.streams.get_mut(&id) else {
                                return;
                            };
                            let mut changed = false;
                            if rec.corked != corked {
                                rec.corked = corked;
                                changed = true;
                            }
                            if let Some(info_props) = info.props() {
                                let next_meta =
                                    StreamMetadata::extract(info_props.get("node.name"), |k| {
                                        info_props.get(k)
                                    });
                                let next_target = parse_stream_target_id(info_props);
                                if next_meta.name != "unknown" && rec.name != next_meta.name {
                                    rec.name = next_meta.name;
                                    changed = true;
                                }
                                if next_meta.app_name.is_some()
                                    && rec.app_name != next_meta.app_name
                                {
                                    rec.app_name = next_meta.app_name;
                                    changed = true;
                                }
                                if next_meta.binary_name.is_some()
                                    && rec.binary_name != next_meta.binary_name
                                {
                                    rec.binary_name = next_meta.binary_name;
                                    changed = true;
                                }
                                if next_meta.media_role.is_some()
                                    && rec.media_role != next_meta.media_role
                                {
                                    rec.media_role = next_meta.media_role;
                                    changed = true;
                                }
                                if next_target.is_some() && rec.target_id != next_target {
                                    rec.target_id = next_target;
                                    changed = true;
                                }
                            }
                            if changed {
                                st.publish_if_changed(&shared_info);
                            }
                        })
                        .param(move |_seq, param_id, _index, _next, param| {
                            if param_id != ParamType::Props {
                                return;
                            }
                            let Some(pod) = param else {
                                return;
                            };
                            if let Some(props_parsed) = parse_props_pod(pod.as_bytes()) {
                                let mut st = state_param.borrow_mut();
                                if let Some(rec) = st.streams.get_mut(&id) {
                                    rec.apply_props(&props_parsed);
                                }
                                st.publish_if_changed(&shared_param);
                            }
                        })
                        .register();

                    node.subscribe_params(&[ParamType::Props]);
                    node.enum_params(0, Some(ParamType::Props), 0, u32::MAX);

                    let state_removed = Rc::downgrade(&state_global);
                    let proxy_listener: ProxyListener = node
                        .upcast_ref()
                        .add_listener_local()
                        .removed(move || {
                            if let Some(st_rc) = state_removed.upgrade() {
                                let mut st = st_rc.borrow_mut();
                                st.nodes.remove(&id);
                                st.listeners.remove(&id);
                            }
                        })
                        .register();

                    let mut st = state_global.borrow_mut();
                    st.nodes.insert(id, node);
                    let entry = st.listeners.entry(id).or_default();
                    entry.push(Box::new(listener));
                    entry.push(Box::new(proxy_listener));
                }
                _ => {}
            }
        })
        .global_remove(move |id| {
            let mut st = state_remove.borrow_mut();
            let removed_sink = st.sinks.remove(&id).is_some();
            let removed_source = st.sources.remove(&id).is_some();
            let removed_stream = st.streams.remove(&id).is_some();
            if st
                .default_metadata
                .as_ref()
                .is_some_and(|(meta_id, _)| *meta_id == id)
            {
                st.default_metadata = None;
            }
            st.nodes.remove(&id);
            let removed_card = st.remove_device_state(id);
            st.listeners.remove(&id);
            if removed_sink || removed_source || removed_stream || removed_card {
                st.publish_if_changed(&shared_remove);
            }
        })
        .register();

    main_loop.run();

    let mut st = state.borrow_mut();
    st.default_metadata = None;
    st.nodes.clear();
    st.devices.clear();
    st.device_cards.clear();
    st.device_routes.clear();
    st.device_route_flags.clear();
    st.device_route_last_seq.clear();
    st.streams.clear();
    st.listeners.clear();

    Ok(())
}

fn parse_stream_target_id(props: &spa::utils::dict::DictRef) -> Option<u32> {
    props
        .get("node.target")
        .or_else(|| props.get("target.node"))
        .or_else(|| props.get("target.object"))
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse::<u32>().ok())
}
