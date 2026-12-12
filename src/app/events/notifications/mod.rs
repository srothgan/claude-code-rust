// SPDX-License-Identifier: Apache-2.0

use crate::agent::notifications::SdkNotification;
use crate::app::{App, SystemSeverity};

/// Historical observations retain transcript content and seed delivery identities.
pub(super) fn handle_sdk_notification(app: &mut App, notification: &SdkNotification, replay: bool) {
    if app.session_runtime.session_id.as_ref().map(crate::agent::model::SessionId::as_str)
        != Some(notification.session_id())
    {
        tracing::debug!(
            target: crate::logging::targets::APP_NOTIFY,
            event_name = "notification_session_mismatch",
            outcome = "dropped",
            reason = "session_mismatch",
            notification_session_id = notification.session_id(),
            active_session_id = app.session_runtime.session_id.as_ref().map(crate::agent::model::SessionId::as_str),
            replay,
            "notification provenance does not match the active session"
        );
        return;
    }
    let new = app.notifications.observe_sdk(&app.config, notification, replay);
    if new && let SdkNotification::SdkNotice { priority, text, .. } = notification {
        let severity = if matches!(priority.as_str(), "high" | "immediate") {
            SystemSeverity::Warning
        } else {
            SystemSeverity::Info
        };
        super::notices::emit_system_notice(app, severity, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{events::ClientEvent, model, settings::SettingsSnapshot};
    use crate::app::platform::notify::{
        NotificationDelivery, NotificationManager, TerminalCapabilities,
    };
    use serde_json::{Value, json};
    use std::cell::RefCell;

    mod live_feedback;

    thread_local! { static DELIVERIES: RefCell<Vec<NotificationDelivery>> = const { RefCell::new(Vec::new()) }; }
    fn collect(delivery: NotificationDelivery) {
        DELIVERIES.with(|items| items.borrow_mut().push(delivery));
    }
    fn deliveries() -> Vec<NotificationDelivery> {
        DELIVERIES.with(|items| std::mem::take(&mut *items.borrow_mut()))
    }

    fn notification_logs(action: impl FnOnce()) -> Vec<Value> {
        let mut records = crate::logging::test_capture::capture(action);
        records.retain(|record| record["target"] == crate::logging::targets::APP_NOTIFY);
        records
    }

    fn app() -> App {
        deliveries();
        let mut app = App::test_default();
        app.session_runtime.activate_session("session-1".into());
        app.notifications =
            NotificationManager::with_delivery(collect, TerminalCapabilities::Other);
        set(&mut app, "preferredNotifChannel", json!("terminal_bell"));
        app
    }

    fn notification_catalog() -> Vec<crate::agent::settings::SettingDescriptor> {
        use crate::agent::settings::{
            SettingDescriptor, SettingKind, SettingsApplication, SettingsScope,
        };
        ["actionsRequired", "turnComplete", "modelDirected"]
            .map(|name| SettingDescriptor {
                id: format!("notifications.{name}"),
                label: name.into(),
                description: String::new(),
                category: "general".into(),
                editor: None,
                key_path: vec!["notifications".into(), name.into()],
                kind: SettingKind::Boolean,
                options: vec![json!(true), json!(false)],
                writable_scopes: vec![SettingsScope::User],
                allows_custom: false,
                reset: String::new(),
                application: SettingsApplication::Host,
                unavailable: None,
            })
            .into()
    }

    fn set(app: &mut App, id: &str, value: Value) {
        let mut snapshot = app.config.snapshot.clone().unwrap_or_default();
        snapshot.cwd.clone_from(&app.cwd_raw);
        snapshot.catalog = notification_catalog();
        snapshot.values.retain(|entry| entry.id != id);
        snapshot.values.extend(SettingsSnapshot::test_value(id, value).values);
        let request_id = "fixture-inspection";
        app.config.pending_settings_request =
            Some(crate::app::config::PendingSettingsRequest::Inspection(request_id.into()));
        inspection_result(app, request_id, Some(snapshot), None);
    }

    fn inspection_result(
        app: &mut App,
        request_id: &str,
        snapshot: Option<SettingsSnapshot>,
        error: Option<String>,
    ) {
        use crate::agent::settings::{SettingsApplication, SettingsPersistence, SettingsResult};
        crate::app::handle_client_event(
            app,
            ClientEvent::SettingsResultReceived {
                session_id: app.session_runtime.session_id.as_ref().unwrap().to_string(),
                request_id: Some(request_id.into()),
                result: SettingsResult {
                    persistence: if error.is_some() {
                        SettingsPersistence::Failure
                    } else {
                        SettingsPersistence::NotRequested
                    },
                    application: SettingsApplication::Blocked,
                    snapshot,
                    error,
                },
            },
        );
    }
    fn update(app: &mut App, update: model::SessionUpdate) {
        crate::app::events::handle_client_event(
            app,
            ClientEvent::SessionUpdate { session_id: "session-1".into(), update },
        );
    }
    fn sdk(app: &mut App, notification: &Value, replay: bool) {
        sdk_session(app, "session-1", notification, replay);
    }
    fn sdk_session(app: &mut App, session: &str, notification: &Value, replay: bool) {
        let envelope: crate::agent::wire::EventEnvelope = serde_json::from_value(json!({
            "event": "session_update", "session_id": session, "update": { "type": "notification_update", "notification": notification, "replay": replay }
        })).expect("SDK notification wire event");
        let crate::agent::wire::BridgeEvent::SessionUpdate { update: wire_update, .. } =
            envelope.event
        else {
            panic!("session update")
        };
        let crate::agent::types::SessionUpdate::NotificationUpdate { notification, replay } =
            wire_update
        else {
            panic!("notification update")
        };
        crate::app::handle_client_event(
            app,
            ClientEvent::SessionUpdate {
                session_id: session.into(),
                update: model::SessionUpdate::NotificationUpdate { notification, replay },
            },
        );
    }
    fn proactive(id: &str) -> Value {
        json!({ "origin": "model_tool", "session_id": "session-1", "tool_use_id": id, "text": "Review is ready", "push_sent": true, "local_sent": false, "disabled_reason": "no_transport", "sent_at": "2026-10-04T10:00:00Z" })
    }
    fn notice(uuid: &str) -> Value {
        json!({ "origin": "sdk_notice", "session_id": "session-1", "uuid": uuid, "key": "replaceable", "text": "Native notice", "priority": "immediate", "color": "yellow", "timeout_ms": 5000 })
    }

    #[test]
    fn footer_alone_cannot_enable_alerts_and_suppressed_ids_stay_consumed() {
        let mut app = app();
        app.notifications.on_focus_lost();
        app.config = crate::app::config::ConfigState::default();
        sdk(&mut app, &proactive("unloaded"), false);
        assert!(deliveries().is_empty());
        app.config.load_footer(None);
        assert!(
            app.config
                .snapshot
                .as_ref()
                .unwrap()
                .catalog
                .iter()
                .any(|entry| entry.id == crate::app::footer::SETTING_ID)
        );
        sdk(&mut app, &proactive("footer"), false);
        assert!(deliveries().is_empty());
        let mut unreadable = SettingsSnapshot {
            cwd: app.cwd_raw.clone(),
            catalog: notification_catalog(),
            ..Default::default()
        };
        for setting in &mut unreadable.catalog {
            setting.unavailable = Some("Cannot read app settings.".into());
            setting.writable_scopes.clear();
        }
        app.config.pending_settings_request =
            Some(crate::app::config::PendingSettingsRequest::Inspection("unreadable".into()));
        inspection_result(&mut app, "unreadable", Some(unreadable), None);
        sdk(&mut app, &proactive("unreadable"), false);
        assert!(deliveries().is_empty());
        set(&mut app, "preferredNotifChannel", json!("terminal_bell"));
        for id in ["unloaded", "footer", "unreadable"] {
            sdk(&mut app, &proactive(id), false);
        }
        assert!(deliveries().is_empty());
        sdk(&mut app, &proactive("later"), false);
        assert_eq!(deliveries().len(), 1);
    }

    #[test]
    fn live_sdk_delivery_respects_focus_category_identity_and_upstream_reports() {
        let logs = notification_logs(|| {
            let mut app = app();
            let acknowledged = app.config.snapshot.take();
            app.notifications.on_focus_lost();
            sdk(&mut app, &proactive("before-settings"), false);
            assert!(deliveries().is_empty());
            app.config.snapshot = acknowledged;
            app.notifications.on_focus_gained();
            sdk(&mut app, &proactive("default-focused"), false);
            assert!(deliveries().is_empty());
            app.notifications.on_focus_lost();
            sdk(&mut app, &proactive("default-on"), false);
            assert_eq!(deliveries().len(), 1);
            set(&mut app, "notifications.modelDirected", json!(false));
            sdk(&mut app, &proactive("off"), false);
            assert!(deliveries().is_empty());
            set(&mut app, "notifications.modelDirected", json!(true));
            sdk(&mut app, &proactive("off"), false); // Suppression consumes the old event.
            assert!(deliveries().is_empty());
            sdk(&mut app, &proactive("live"), false);
            sdk(&mut app, &proactive("live"), false);
            let sent = deliveries();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].body, "Review is ready");
            assert!(sent[0].ring_bell && !sent[0].send_desktop);
            for (id, field, value) in [
                ("already-local", "local_sent", json!(true)),
                ("native-off", "disabled_reason", json!("config_off")),
                ("user-present", "disabled_reason", json!("user_present")),
                ("future-suppression", "disabled_reason", json!("future_reason")),
                ("missing-local-report", "local_sent", Value::Null),
                ("stale-session", "session_id", json!("old-session")),
            ] {
                let mut payload = proactive(id);
                payload[field] = value;
                sdk(&mut app, &payload, false);
            }
            assert!(deliveries().is_empty());
            app.notifications.on_focus_gained();
            sdk(&mut app, &proactive("focused"), false);
            app.notifications.on_focus_lost();
            sdk(&mut app, &proactive("focused"), false);
            assert!(deliveries().is_empty());
            set(&mut app, "preferredNotifChannel", json!("notifications_disabled"));
            sdk(&mut app, &proactive("disabled-transport"), false);
            assert!(deliveries().is_empty());
        });
        for reason in [
            "settings_unavailable",
            "terminal_focused",
            "category_disabled",
            "duplicate",
            "upstream_local_delivery",
            "sdk_suppressed",
            "missing_local_report",
            "session_mismatch",
            "notifications_disabled",
        ] {
            assert!(logs.iter().any(|record| record["reason"] == reason), "missing {reason}");
        }
        let delivered = logs
            .iter()
            .find(|record| {
                record["event_name"] == "notification_delivery_decided"
                    && record["outcome"] == "dispatch"
            })
            .expect("delivery decision");
        assert_eq!(delivered["span"]["session_id"], "session-1");
        assert_eq!(delivered["span"]["tool_call_id"], "default-on");
        assert_eq!(delivered["notification_method"], "TerminalBell");
        assert_eq!(delivered["ring_bell"], true);
        assert!(!serde_json::to_string(&logs).expect("diagnostics").contains("Review is ready"));
    }
}
