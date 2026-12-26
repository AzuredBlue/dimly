//! D-Bus: the session's, except where noted.
use futures_util::StreamExt;
use std::sync::Mutex;
use std::time::Duration;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::export::serde::Serialize;
use zbus::message::Type;
use zbus::zvariant::{DynamicDeserialize, DynamicType, OwnedValue};
use zbus::{MatchRule, Message, MessageStream, Result};

/// A service that does not answer for this long counts as failing.
const TIMEOUT: Duration = Duration::from_secs(5);

/// A service, one of its objects, and an interface of that object.
pub type Object<'a> = (&'a str, &'a str, &'a str);

/// The connection, shared by every thread.
pub fn session() -> Result<Connection> {
    static SESSION: Mutex<Option<Connection>> = Mutex::new(None);
    let mut session = SESSION.lock().unwrap();
    match &*session {
        Some(open) => Ok(open.clone()),
        None => {
            let open = Builder::session()?.method_timeout(TIMEOUT).build()?;
            Ok(session.insert(open).clone())
        }
    }
}

/// Calls a method and waits for its reply.
pub fn call(to: Object, method: &str, body: &(impl Serialize + DynamicType)) -> Result<Message> {
    let (service, path, interface) = to;
    session()?.call_method(Some(service), path, Some(interface), method, body)
}

/// Reads a property.
pub fn get<T: TryFrom<OwnedValue>>(of: Object, name: &str) -> Result<T>
where
    T::Error: Into<zbus::zvariant::Error>,
{
    let (service, path, interface) = of;
    let properties = (service, path, "org.freedesktop.DBus.Properties");
    let reply = call(properties, "Get", &(interface, name))?;
    let value: OwnedValue = read(&reply)?;
    T::try_from(value).map_err(|e| zbus::Error::Variant(e.into()))
}

/// The content of a message.
pub fn read<T: for<'a> DynamicDeserialize<'a>>(message: &Message) -> Result<T> {
    message.body().deserialize()
}

/// The signals `member` of an object, or every signal of its interface if empty.
pub fn signal<'a>(from: Object<'a>, member: &'a str) -> MatchRule<'a> {
    let (service, path, interface) = from;
    let build = || {
        let rule = MatchRule::builder().msg_type(Type::Signal);
        let rule = rule.sender(service)?.path(path)?.interface(interface)?;
        Result::Ok(if member.is_empty() {
            rule
        } else {
            rule.member(member)?
        })
    };
    build().expect("valid names").build()
}

/// The signal that a service started or ended: its name, and its old and new owner, empty for none.
pub fn owner_changed(service: &str) -> MatchRule<'_> {
    let build = || {
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .arg(0, service)
    };
    build().expect("valid names").build()
}

/// Runs `f` on the event loop for each message that matches.
pub fn listen(rule: MatchRule<'static>, f: impl Fn(Message) + 'static) {
    listen_on(session(), rule, f);
}

/// The same for the services that all users share.
pub fn listen_system(rule: MatchRule<'static>, f: impl Fn(Message) + 'static) {
    listen_on(Connection::system(), rule, f);
}

fn listen_on(bus: Result<Connection>, rule: MatchRule<'static>, f: impl Fn(Message) + 'static) {
    let Ok(bus) = bus else { return };
    let _ = slint::spawn_local(async move {
        let Ok(mut messages) = MessageStream::for_match_rule(rule, bus.inner(), None).await else {
            return;
        };
        while let Some(message) = messages.next().await {
            if let Ok(message) = message {
                f(message);
            }
        }
    });
}
