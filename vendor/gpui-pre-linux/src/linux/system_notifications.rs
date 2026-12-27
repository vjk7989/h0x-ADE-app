//! System notifications over the XDG notifications D-Bus interface.
//!
//! HyperOx: calls the interface directly over `ashpd`'s zbus, without `notify-rust`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui::{
    ForegroundExecutor, SharedString, SystemNotification, SystemNotificationResponse, Task,
};

/// The XDG action key invoked when the user activates the notification body
/// rather than a specific action button.
const DEFAULT_ACTION: &str = "default";

/// Both the well-known bus name and the interface of the notification service.
const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

type ResponseCallback = Rc<RefCell<Option<Box<dyn FnMut(SystemNotificationResponse)>>>>;

pub(crate) struct SystemNotificationState {
    response_sender: mpsc::UnboundedSender<SystemNotificationResponse>,
    response_receiver: Option<mpsc::UnboundedReceiver<SystemNotificationResponse>>,
    callback: ResponseCallback,
    _response_task: Option<Task<()>>,
}

impl SystemNotificationState {
    pub(crate) fn new() -> Self {
        let (response_sender, response_receiver) = mpsc::unbounded();
        Self {
            response_sender,
            response_receiver: Some(response_receiver),
            callback: Rc::new(RefCell::new(None)),
            _response_task: None,
        }
    }

    pub(crate) fn show(&self, app_name: Option<&str>, notification: SystemNotification) {
        let request = NotifyRequest::new(app_name, &notification);
        let sender = self.response_sender.clone();
        let tag = notification.tag;
        // Connecting to the session bus and waiting for the notification to
        // close both block, so they run off the UI thread.
        #[cfg(any(feature = "wayland", feature = "x11"))]
        {
            let spawn_result = std::thread::Builder::new()
                .name("system-notification".to_string())
                .spawn(move || {
                    let invoked = ashpd::zbus::block_on(async {
                        let connection = ashpd::zbus::Connection::session().await?;
                        notify_and_wait(&connection, &request).await
                    });
                    let transport_id = match invoked {
                        Ok(Some(transport_id)) => transport_id,
                        // Closed without being activated.
                        Ok(None) => return,
                        Err(error) => {
                            log::warn!("failed to show system notification: {error}");
                            return;
                        }
                    };
                    let Some(action_id) = response_action_id(&transport_id, &request.action_ids)
                    else {
                        log::warn!("system notification returned unknown action {transport_id:?}");
                        return;
                    };
                    sender
                        .unbounded_send(SystemNotificationResponse { tag, action_id })
                        .ok();
                });
            if let Err(error) = spawn_result {
                log::warn!("failed to spawn system notification thread: {error}");
            }
        }
    }

    pub(crate) fn dismiss(&self, _tag: &str) {
        // The XDG notifications protocol only allows closing via the
        // server-assigned id, which stays on the thread waiting for the
        // response; stale notifications simply age out of the shade.
    }

    pub(crate) fn on_response(
        &mut self,
        executor: &ForegroundExecutor,
        callback: Box<dyn FnMut(SystemNotificationResponse)>,
    ) {
        *self.callback.borrow_mut() = Some(callback);

        // Responses arrive from per-notification threads; this task hands
        // them to the registered callback on the main thread.
        if let Some(mut receiver) = self.response_receiver.take() {
            let callback = self.callback.clone();
            self._response_task = Some(executor.spawn(async move {
                while let Some(response) = receiver.next().await {
                    // Take the callback out for the call: it may re-enter the
                    // platform or replace itself.
                    let taken = callback.borrow_mut().take();
                    if let Some(mut taken) = taken {
                        taken(response);
                        callback.borrow_mut().get_or_insert(taken);
                    }
                }
            }));
        }
    }
}

/// The arguments of `Notify` that come from a [`SystemNotification`].
struct NotifyRequest {
    app_name: String,
    summary: String,
    body: String,
    /// Alternating action keys and labels, the default action first.
    actions: Vec<String>,
    /// The caller's action id for each action key other than the default.
    action_ids: HashMap<String, SharedString>,
}

impl NotifyRequest {
    fn new(app_name: Option<&str>, notification: &SystemNotification) -> Self {
        let app_name = match app_name {
            Some(app_name) => app_name.to_string(),
            None => std::env::current_exe()
                .ok()
                .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
                .unwrap_or_default(),
        };
        let mut actions = vec![DEFAULT_ACTION.to_string(), DEFAULT_ACTION.to_string()];
        let mut action_ids = HashMap::new();
        for (index, action) in notification.actions.iter().enumerate() {
            let transport_id = format!("gpui-action-{index}");
            actions.push(transport_id.clone());
            actions.push(action.label.to_string());
            action_ids.insert(transport_id, action.id.clone());
        }
        Self {
            app_name,
            summary: notification.title.to_string(),
            body: notification.body.to_string(),
            actions,
            action_ids,
        }
    }
}

/// Shows a notification and waits until it is answered or closed.
///
/// Returns the invoked action key, or `None` if the notification closed without
/// one or the connection ended.
#[cfg(any(feature = "wayland", feature = "x11"))]
async fn notify_and_wait(
    connection: &ashpd::zbus::Connection,
    request: &NotifyRequest,
) -> ashpd::zbus::Result<Option<String>> {
    use ashpd::zbus::{MatchRule, MessageStream, message, zvariant::Value};

    // Subscribe before `Notify`, so that a fast response is not lost.
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .interface(SERVICE)?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, connection, None).await?;

    let id: u32 = connection
        .call_method(
            Some(SERVICE),
            OBJECT_PATH,
            Some(SERVICE),
            "Notify",
            &(
                request.app_name.as_str(),
                0u32, // replaces no notification
                "",   // no icon
                request.summary.as_str(),
                request.body.as_str(),
                &request.actions,
                HashMap::<&str, Value<'_>>::new(), // no hints
                -1i32,                             // the server's default timeout
            ),
        )
        .await?
        .body()
        .deserialize()?;

    // The stream ends after an error when the connection does.
    while let Some(Ok(signal)) = signals.next().await {
        match signal.header().member().map(|member| member.as_str()) {
            Some("ActionInvoked") => {
                if let Ok((signal_id, action)) = signal.body().deserialize::<(u32, String)>()
                    && signal_id == id
                {
                    return Ok(Some(action));
                }
            }
            Some("NotificationClosed") => {
                if let Ok((signal_id, _reason)) = signal.body().deserialize::<(u32, u32)>()
                    && signal_id == id
                {
                    return Ok(None);
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

fn response_action_id(
    transport_id: &str,
    action_ids: &HashMap<String, SharedString>,
) -> Option<Option<SharedString>> {
    if transport_id == DEFAULT_ACTION {
        Some(None)
    } else {
        action_ids.get(transport_id).cloned().map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_action_ids_do_not_collide_with_transport_action_ids() {
        let action_ids = HashMap::from([
            ("gpui-action-0".to_string(), SharedString::from("default")),
            ("gpui-action-1".to_string(), SharedString::from("__closed")),
        ]);

        assert_eq!(response_action_id(DEFAULT_ACTION, &action_ids), Some(None));
        assert_eq!(
            response_action_id("gpui-action-0", &action_ids),
            Some(Some("default".into()))
        );
        assert_eq!(
            response_action_id("gpui-action-1", &action_ids),
            Some(Some("__closed".into()))
        );
        assert_eq!(response_action_id("unknown", &action_ids), None);
    }

    fn notification(title: &str, body: &str, actions: &[(&str, &str)]) -> SystemNotification {
        SystemNotification {
            tag: "tag".into(),
            title: SharedString::from(title.to_string()),
            body: SharedString::from(body.to_string()),
            actions: actions
                .iter()
                .map(|(id, label)| gpui::SystemNotificationAction {
                    id: SharedString::from(id.to_string()),
                    label: SharedString::from(label.to_string()),
                })
                .collect(),
        }
    }

    #[test]
    fn a_request_without_actions_has_only_the_default_one() {
        let request = NotifyRequest::new(Some("App"), &notification("Title", "Body", &[]));
        assert_eq!(request.app_name, "App");
        assert_eq!(request.summary, "Title");
        assert_eq!(request.body, "Body");
        assert_eq!(request.actions, ["default", "default"]);
        assert!(request.action_ids.is_empty());
    }

    #[test]
    fn a_request_keeps_the_order_of_the_actions() {
        let actions = [("open", "Open it"), ("default", "")];
        let request = NotifyRequest::new(Some("App"), &notification("Title", "Body", &actions));
        assert_eq!(
            request.actions,
            [
                "default",
                "default",
                "gpui-action-0",
                "Open it",
                "gpui-action-1",
                ""
            ]
        );
        assert_eq!(
            request.action_ids,
            HashMap::from([
                ("gpui-action-0".to_string(), SharedString::from("open")),
                ("gpui-action-1".to_string(), SharedString::from("default")),
            ])
        );
    }

    #[test]
    fn a_request_keeps_empty_texts_and_special_characters() {
        let request = NotifyRequest::new(Some(""), &notification("", "", &[]));
        assert_eq!(request.app_name, "");
        assert_eq!(request.summary, "");
        assert_eq!(request.body, "");

        let text = "<b>50 %</b> &amp; \"ü\"你🦀\n\tend";
        let request = NotifyRequest::new(Some(text), &notification(text, text, &[("id", text)]));
        assert_eq!(request.app_name, text);
        assert_eq!(request.summary, text);
        assert_eq!(request.body, text);
        assert_eq!(request.actions[3], text);
    }

    #[test]
    fn a_request_without_an_app_name_uses_the_name_of_the_program() {
        let request = NotifyRequest::new(None, &notification("Title", "Body", &[]));
        let program = std::env::current_exe().unwrap();
        assert_eq!(
            request.app_name,
            program.file_name().unwrap().to_str().unwrap()
        );
    }

    /// `notify_and_wait` against a small bus on a socket pair. The session bus is not used, and
    /// every wait has a time limit.
    #[cfg(any(feature = "wayland", feature = "x11"))]
    mod on_a_bus {
        use super::*;

        use std::io::{Read as _, Write as _};
        use std::net::Shutdown;
        use std::os::unix::net::UnixStream;
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        use ashpd::zbus;
        use zbus::Message;
        use zbus::export::serde::Serialize;
        use zbus::zvariant::serialized::{Context, Data};
        use zbus::zvariant::{DynamicType, LE, OwnedValue};

        const LIMIT: Duration = Duration::from_secs(10);
        /// The id that the service gives the notification.
        const ID: u32 = 7;

        /// The service's side of the connection.
        struct Bus(UnixStream);

        impl Bus {
            fn read(&self, length: usize) -> Vec<u8> {
                let mut bytes = vec![0; length];
                (&self.0).read_exact(&mut bytes).unwrap();
                bytes
            }

            fn read_line(&self) -> String {
                let mut line = Vec::new();
                while !line.ends_with(b"\r\n") {
                    line.extend(self.read(1));
                }
                String::from_utf8(line).unwrap().trim_end().to_string()
            }

            fn read_call(&self, member: &str) -> Message {
                let mut bytes = self.read(16);
                assert_eq!(bytes[0], b'l');
                let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                let rest = number(12).next_multiple_of(8) + number(4);
                bytes.extend(self.read(rest as usize));
                // SAFETY: zbus made these bytes, and they refer to no file descriptors.
                let call =
                    unsafe { Message::from_bytes(Data::new(bytes, Context::new_dbus(LE, 0))) }
                        .unwrap();
                assert_eq!(call.header().member().unwrap().as_str(), member);
                call
            }

            fn send(&self, message: zbus::Result<Message>) {
                (&self.0).write_all(message.unwrap().data()).unwrap();
            }

            fn reply(&self, call: &Message, body: &(impl Serialize + DynamicType)) {
                self.send(Message::method_return(&call.header()).and_then(|m| m.build(body)));
            }

            fn signal(&self, member: &str, body: &(impl Serialize + DynamicType)) {
                self.signal_of(SERVICE, member, body);
            }

            fn signal_of(
                &self,
                interface: &str,
                member: &str,
                body: &(impl Serialize + DynamicType),
            ) {
                self.send(
                    Message::signal(OBJECT_PATH, interface, member).and_then(|m| m.build(body)),
                );
            }

            /// Everything up to the first call of `notify_and_wait`.
            fn welcome(&self) {
                assert_eq!(self.read(1), [0]);
                assert!(self.read_line().starts_with("AUTH EXTERNAL "));
                (&self.0)
                    .write_all(b"OK 0123456789abcdef0123456789abcdef\r\n")
                    .unwrap();
                assert_eq!(self.read_line(), "NEGOTIATE_UNIX_FD");
                assert_eq!(self.read_line(), "BEGIN");
                (&self.0).write_all(b"AGREE_UNIX_FD\r\n").unwrap();
                self.reply(&self.read_call("Hello"), &":1.1");
            }
        }

        /// Runs `notify_and_wait`. `serve` gets the `Notify` call and plays the service; the bus
        /// stays connected after it, until there is a result.
        fn run(
            request: NotifyRequest,
            serve: impl FnOnce(&Bus, &Message) + Send + 'static,
        ) -> zbus::Result<Option<String>> {
            let (client, bus) = UnixStream::pair().unwrap();
            bus.set_read_timeout(Some(LIMIT)).unwrap();
            bus.set_write_timeout(Some(LIMIT)).unwrap();
            let service = thread::spawn(move || {
                let bus = Bus(bus);
                bus.welcome();
                // The subscription comes before the notification.
                bus.reply(&bus.read_call("AddMatch"), &());
                serve(&bus, &bus.read_call("Notify"));
                bus
            });
            let (sender, receiver) = mpsc::channel();
            thread::spawn(move || {
                sender.send(zbus::block_on(async {
                    let connection = zbus::connection::Builder::async_io_unix_stream(client)
                        .build()
                        .await?;
                    notify_and_wait(&connection, &request).await
                }))
            });
            let result = receiver.recv_timeout(LIMIT);
            drop(service.join().expect("the service failed"));
            result.expect("no result within the time limit")
        }

        fn request() -> NotifyRequest {
            let actions = [("open", "Open"), ("later", "Later")];
            NotifyRequest::new(Some("App"), &notification("Title", "Body", &actions))
        }

        #[test]
        fn notify_gets_the_arguments_of_the_specification() {
            let text = "<b>50 %</b> ü 🦀";
            let request = NotifyRequest::new(Some("App"), &notification(text, "", &[("id", text)]));
            let result = run(request, move |bus, notify| {
                let header = notify.header();
                assert_eq!(
                    header.destination().unwrap().as_str(),
                    "org.freedesktop.Notifications"
                );
                assert_eq!(
                    header.path().unwrap().as_str(),
                    "/org/freedesktop/Notifications"
                );
                assert_eq!(
                    header.interface().unwrap().as_str(),
                    "org.freedesktop.Notifications"
                );
                let body = notify.body();
                assert_eq!(body.signature().to_string_no_parens(), "susssasa{sv}i");
                type Arguments = (
                    String,
                    u32,
                    String,
                    String,
                    String,
                    Vec<String>,
                    HashMap<String, OwnedValue>,
                    i32,
                );
                let (app_name, replaces, icon, summary, text_body, actions, hints, timeout) =
                    body.deserialize::<Arguments>().unwrap();
                assert_eq!(app_name, "App");
                assert_eq!(replaces, 0);
                assert_eq!(icon, "");
                assert_eq!(summary, text);
                assert_eq!(text_body, "");
                assert_eq!(actions, ["default", "default", "gpui-action-0", text]);
                assert!(hints.is_empty());
                assert_eq!(timeout, -1);
                bus.reply(notify, &ID);
                bus.signal("NotificationClosed", &(ID, 1u32));
            });
            assert_eq!(result.unwrap(), None);
        }

        #[test]
        fn a_click_returns_its_action_and_other_notifications_are_ignored() {
            let result = run(request(), |bus, notify| {
                bus.reply(notify, &ID);
                bus.signal("ActionInvoked", &(ID + 1, "gpui-action-0"));
                bus.signal("NotificationClosed", &(ID + 1, 1u32));
                bus.signal("ActionInvoked", &(ID, "gpui-action-1"));
                bus.signal("NotificationClosed", &(ID, 2u32));
            });
            assert_eq!(result.unwrap().as_deref(), Some("gpui-action-1"));
        }

        #[test]
        fn a_closed_notification_returns_no_action() {
            let result = run(request(), |bus, notify| {
                bus.reply(notify, &ID);
                bus.signal("NotificationClosed", &(ID, 2u32));
                bus.signal("ActionInvoked", &(ID, "default"));
            });
            assert_eq!(result.unwrap(), None);
        }

        #[test]
        fn a_click_before_the_reply_is_not_lost() {
            let result = run(request(), |bus, notify| {
                bus.signal("ActionInvoked", &(ID, "default"));
                bus.reply(notify, &ID);
            });
            assert_eq!(result.unwrap().as_deref(), Some("default"));
        }

        #[test]
        fn signals_that_do_not_fit_are_ignored() {
            let result = run(request(), |bus, notify| {
                bus.reply(notify, &ID);
                bus.signal("ActionInvoked", &());
                bus.signal("ActionInvoked", &ID);
                bus.signal("ActionInvoked", &("7", "default"));
                bus.signal("NotificationClosed", &(ID, "expired"));
                bus.signal("ActivationToken", &(ID, "token"));
                bus.signal_of("org.example.Other", "ActionInvoked", &(ID, "default"));
                bus.signal("ActionInvoked", &(ID, "gpui-action-0"));
            });
            assert_eq!(result.unwrap().as_deref(), Some("gpui-action-0"));
        }

        #[test]
        fn a_bus_that_goes_away_ends_the_wait() {
            let result = run(request(), |bus, notify| {
                bus.reply(notify, &ID);
                bus.0.shutdown(Shutdown::Both).unwrap();
            });
            assert_eq!(result.unwrap(), None);
        }

        #[test]
        fn a_bus_that_goes_away_before_the_reply_is_an_error() {
            let result = run(request(), |bus, _| {
                bus.0.shutdown(Shutdown::Both).unwrap();
            });
            assert!(result.is_err());
        }

        #[test]
        fn a_missing_notification_service_is_an_error() {
            const UNKNOWN: &str = "org.freedesktop.DBus.Error.ServiceUnknown";
            let result = run(request(), |bus, notify| {
                bus.send(
                    Message::error(&notify.header(), UNKNOWN).and_then(|m| m.build(&"no service")),
                );
            });
            match result {
                Err(zbus::Error::MethodError(name, _, _)) => assert_eq!(name.as_str(), UNKNOWN),
                other => panic!("expected a method error, got {other:?}"),
            }
        }
    }
}
