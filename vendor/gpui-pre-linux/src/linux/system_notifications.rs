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
}
