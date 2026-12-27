use std::time::Instant;

use crate::app::subscription_mgr::LoopInbox;
#[cfg(any(
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa",
    feature = "hyprland-ipc",
    feature = "sway-ipc",
))]
use crate::app::subscription_mgr::fanout_event;
use crate::reconcile::AnimationTickScope;
use crate::wayland::WaylandState;

use super::LoopRuntime;

/// Phase 1: collect due timers, provider samples, animation frames, async assets, and IPC inputs.
pub(crate) fn collect_sources<M: Clone + 'static>(
    rt: &mut LoopRuntime<M>,
    wl: &mut WaylandState,
    now: Instant,
) {
    let anim_dirty = {
        let mut guard = rt.inbox.borrow_mut();
        rt.core.collect_core_due_with_scope(
            now,
            AnimationTickScope::SpritesOnly,
            &mut guard.messages,
        )
    };
    for rk in anim_dirty {
        if let Some(s) = rt.core.reconciler.surfaces.get(&rk) {
            let buf_rects = s.dirty_buffer_rects();
            wl.notify_surface_damage(rk, &buf_rects, s.full_redraw);
        }
    }

    #[cfg(feature = "screencopy")]
    {
        rt.capture_streams.tick_rate_limits(now, wl, &rt.qh);
        let mut completions = Vec::new();
        rt.capture_streams
            .decode_worker
            .drain_completions(&mut completions);
        if !completions.is_empty() {
            let mut guard = rt.inbox.borrow_mut();
            for item in completions {
                match item {
                    crate::app::capture_stream::DecodeCompletion::OneShot { request_id, frame } => {
                        if let Some(cb) = rt.pending_screencopy_callbacks.remove(&request_id) {
                            guard.messages.push_back(cb(Ok(frame)));
                        }
                    }
                    crate::app::capture_stream::DecodeCompletion::StreamFrame {
                        stream_id,
                        slot_id,
                        decoded,
                        transform,
                        damage,
                        presentation_time_ns,
                        output_mode,
                    } => {
                        rt.capture_streams.on_shm_decoded(
                            stream_id,
                            slot_id,
                            decoded,
                            transform,
                            damage,
                            presentation_time_ns,
                            output_mode,
                            wl,
                            &rt.qh,
                            &mut rt.core.renderer,
                            &mut rt.core.assets,
                            &mut rt.core.reconciler,
                            &mut guard.messages,
                        );
                    }
                }
            }
        }
    }

    let mut guard = rt.inbox.borrow_mut();
    let LoopInbox {
        messages,
        file_watch_events,
        #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
        audio_capture_frames,
        #[cfg(feature = "hyprland-ipc")]
        hyprland_events,
        #[cfg(feature = "sway-ipc")]
        sway_events,
        #[cfg(feature = "dbus")]
        dbus_signal_events,
        #[cfg(feature = "dbus")]
        dbus_watch_name_events,
        #[cfg(feature = "dbus")]
        dbus_watch_properties_events,
        #[cfg(feature = "global-shortcuts")]
        global_shortcut_events,
        #[cfg(feature = "control-ipc")]
        control_signals,
        #[cfg(feature = "control-ipc")]
        control_commands,
    } = &mut *guard;

    for ev in file_watch_events.drain(..) {
        let mut last_match: Option<usize> = None;
        for (i, (watched_paths, _)) in rt.sub_mgr.file_watch_subs.iter().enumerate() {
            if crate::system::watch::event_matches_watched_paths(&ev, watched_paths)
                && let Some(prev_i) = last_match.replace(i)
            {
                messages.push_back(rt.sub_mgr.file_watch_subs[prev_i].1.call(ev.clone()));
            }
        }
        if let Some(idx) = last_match {
            messages.push_back(rt.sub_mgr.file_watch_subs[idx].1.call(ev));
        }
    }

    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    {
        if rt.core.audio_client.has_pending() {
            let (snap_opt, events) = rt.core.audio_client.drain_updates();
            if let Some(snap) = snap_opt {
                fanout_event(snap, &rt.sub_mgr.audio_snapshot_subs, messages);
            }
            for ev in events {
                fanout_event(ev, &rt.sub_mgr.audio_event_subs, messages);
            }
        }
        for (filter_key, frame) in audio_capture_frames.drain(..) {
            let mut last_match: Option<usize> = None;
            for (i, (sub_k, _, _, _)) in rt.sub_mgr.audio_capture_subs.iter().enumerate() {
                if *sub_k == filter_key
                    && let Some(prev_i) = last_match.replace(i)
                {
                    messages.push_back(rt.sub_mgr.audio_capture_subs[prev_i].3.call(frame.clone()));
                }
            }
            if let Some(idx) = last_match {
                messages.push_back(rt.sub_mgr.audio_capture_subs[idx].3.call(frame));
            }
        }
    }

    #[cfg(feature = "hyprland-ipc")]
    {
        let emit_compositor =
            rt.core.hyprland_client.is_some() && !rt.sub_mgr.compositor_subs.is_empty();
        for ev in hyprland_events.drain(..) {
            if emit_compositor
                && let Some(ce) = crate::compositor::CompositorEvent::from_hyprland(&ev)
            {
                fanout_event(ce, &rt.sub_mgr.compositor_subs, messages);
            }
            fanout_event(ev, &rt.sub_mgr.hyprland_subs, messages);
        }
    }

    #[cfg(feature = "sway-ipc")]
    {
        #[cfg(feature = "hyprland-ipc")]
        let hyprland_primary = rt.core.hyprland_client.is_some();
        #[cfg(not(feature = "hyprland-ipc"))]
        let hyprland_primary = false;
        let emit_compositor = !hyprland_primary
            && rt.core.sway_client.is_some()
            && !rt.sub_mgr.compositor_subs.is_empty();
        for ev in sway_events.drain(..) {
            if emit_compositor && let Some(ce) = crate::compositor::CompositorEvent::from_sway(&ev)
            {
                fanout_event(ce, &rt.sub_mgr.compositor_subs, messages);
            }
            fanout_event(ev, &rt.sub_mgr.sway_subs, messages);
        }
    }

    #[cfg(feature = "dbus")]
    {
        fanout_keyed_events(dbus_signal_events, &rt.sub_mgr.dbus_signal_subs, messages);
        fanout_keyed_events(
            dbus_watch_name_events,
            &rt.sub_mgr.dbus_watch_name_subs,
            messages,
        );
        fanout_keyed_events(
            dbus_watch_properties_events,
            &rt.sub_mgr.dbus_watch_properties_subs,
            messages,
        );

        rt.sub_mgr.dbus_notifications.drain_into(messages);
        rt.sub_mgr.dbus_tray.drain_into(messages);
        rt.sub_mgr.dbus_power_profiles.drain_into(messages);
        rt.sub_mgr.dbus_network_manager.drain_into(messages);
        rt.sub_mgr.dbus_upower.drain_into(messages);
        rt.sub_mgr.dbus_udisks.drain_into(messages);
        rt.sub_mgr.dbus_logind.drain_into(messages);
        rt.sub_mgr.dbus_bluetooth.drain_into(messages);
        rt.sub_mgr.dbus_bluetooth_agent.drain_into(messages);
        rt.sub_mgr.dbus_modem.drain_into(messages);
        rt.sub_mgr.dbus_screensaver.drain_into(messages);
        rt.sub_mgr.dbus_screensaver_server.drain_into(messages);
        rt.sub_mgr.dbus_geoclue.drain_into(messages);
        rt.sub_mgr.dbus_portal_settings.drain_into(messages);
        rt.sub_mgr.dbus_memory_monitor.drain_into(messages);
        rt.sub_mgr.dbus_mpris.drain_into(messages);
        rt.sub_mgr.dbus_action_results.drain_into(messages);
        rt.sub_mgr.dbus_nm_secret_agent.drain_into(messages);
        rt.sub_mgr.dbus_iwd.drain_into(messages);
        rt.sub_mgr.dbus_iwd_agent.drain_into(messages);
        rt.sub_mgr.dbus_networkd.drain_into(messages);
        rt.sub_mgr.dbus_sensors.drain_into(messages);
        rt.sub_mgr.dbus_polkit_agent.drain_into(messages);
        rt.sub_mgr.dbus_polkit_authority.drain_into(messages);
        rt.sub_mgr.dbus_systemd_user.drain_into(messages);
        rt.sub_mgr.dbus_systemd_system.drain_into(messages);
        rt.sub_mgr.dbus_timedate.drain_into(messages);
        rt.sub_mgr.dbus_hostname.drain_into(messages);
        rt.sub_mgr.dbus_locale.drain_into(messages);
        rt.sub_mgr.dbus_accounts.drain_into(messages);
        rt.sub_mgr.dbus_fprint_verify.drain_into(messages);
        rt.sub_mgr.dbus_fprint_enroll.drain_into(messages);
        rt.sub_mgr.dbus_gamemode.drain_into(messages);
        rt.sub_mgr.dbus_fwupd.drain_into(messages);
        rt.sub_mgr.dbus_cups.drain_into(messages);
        rt.sub_mgr.dbus_kdeconnect.drain_into(messages);
        rt.sub_mgr.dbus_colord.drain_into(messages);
    }

    #[cfg(feature = "pam")]
    rt.sub_mgr.pam_auth.drain_into(messages);

    #[cfg(feature = "global-shortcuts")]
    {
        for (filter_key, ev) in global_shortcut_events.drain(..) {
            let mut last_match: Option<usize> = None;
            for (i, (sub_k, _, _, _)) in rt.sub_mgr.global_shortcut_subs.iter().enumerate() {
                if *sub_k == filter_key
                    && let Some(prev_i) = last_match.replace(i)
                {
                    messages.push_back(rt.sub_mgr.global_shortcut_subs[prev_i].3.call(ev.clone()));
                }
            }
            if let Some(idx) = last_match {
                messages.push_back(rt.sub_mgr.global_shortcut_subs[idx].3.call(ev));
            }
        }
    }

    #[cfg(feature = "control-ipc")]
    {
        for sig in control_signals.drain(..) {
            for (expected, msg) in &rt.sub_mgr.control_signal_subs {
                if *expected == sig {
                    messages.push_back(msg.clone());
                }
            }
        }
        for (sock_path, req) in control_commands.drain(..) {
            let mut last_match: Option<usize> = None;
            for (i, (sub_path, _)) in rt.sub_mgr.control_socket_subs.iter().enumerate() {
                if *sub_path == sock_path
                    && let Some(prev_i) = last_match.replace(i)
                {
                    messages.push_back(rt.sub_mgr.control_socket_subs[prev_i].1.call(req.clone()));
                }
            }
            if let Some(idx) = last_match {
                messages.push_back(rt.sub_mgr.control_socket_subs[idx].1.call(req));
            }
        }
    }

    #[cfg(feature = "accessibility")]
    {
        if rt.a11y_bridge.drain_and_dispatch(
            &rt.core.reconciler.surfaces,
            &rt.core.reconciler.arena,
            messages,
        ) {
            rt.a11y_dirty = true;
        }
    }
}

#[cfg(feature = "dbus")]
fn fanout_keyed_events<K: PartialEq, E: Clone, M>(
    events: &mut std::collections::VecDeque<(K, E)>,
    subs: &[(K, crate::arena::FrameSharedFn<E, M>)],
    messages: &mut std::collections::VecDeque<M>,
) {
    for (event_key, ev) in events.drain(..) {
        let mut last_match: Option<usize> = None;
        for (i, (sub_k, _)) in subs.iter().enumerate() {
            if *sub_k == event_key
                && let Some(prev_i) = last_match.replace(i)
            {
                messages.push_back(subs[prev_i].1.call(ev.clone()));
            }
        }
        if let Some(idx) = last_match {
            messages.push_back(subs[idx].1.call(ev));
        }
    }
}
