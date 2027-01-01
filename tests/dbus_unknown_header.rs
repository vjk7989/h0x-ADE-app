//! A D-Bus message with an unknown header field or an unknown flag must not end the connection
//! (RUSTSEC-2026-0724, fixed in zbus 5.19.1; the app uses 5.19.3).
//!
//! A small bus on a socket pair sends messages that are built by hand. The session bus is not
//! used, and every wait has a time limit.

#![cfg(target_os = "linux")]

use std::fs::File;
use std::future::{Future, poll_fn};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::pin::Pin;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use zbus::export::futures_core::Stream;
use zbus::message::Type;
use zbus::{Connection, Message, MessageStream};

const LIMIT: Duration = Duration::from_secs(10);

const OBJECT_PATH: &str = "/org/example/Object";
const INTERFACE: &str = "org.example.Interface";

// The codes of the known header fields. 2 is the interface.
const PATH: u8 = 1;
const MEMBER: u8 = 3;
const REPLY_SERIAL: u8 = 5;
const SENDER: u8 = 7;
const SIGNATURE: u8 = 8;
const UNIX_FDS: u8 = 9;

const METHOD_RETURN: u8 = 2;
const SIGNAL: u8 = 4;

#[derive(Clone, Copy)]
enum Order {
    Little,
    Big,
}

/// Writes D-Bus values. The first byte lies on an 8 byte boundary of the message.
struct Wire {
    order: Order,
    bytes: Vec<u8>,
}

impl Wire {
    fn new(order: Order) -> Self {
        let bytes = Vec::new();
        Self { order, bytes }
    }

    fn pad(&mut self, alignment: usize) {
        while self.bytes.len() % alignment != 0 {
            self.bytes.push(0);
        }
    }

    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.pad(4);
        self.bytes.extend(match self.order {
            Order::Little => value.to_le_bytes(),
            Order::Big => value.to_be_bytes(),
        });
    }

    fn u64(&mut self, value: u64) {
        self.pad(8);
        self.bytes.extend(match self.order {
            Order::Little => value.to_le_bytes(),
            Order::Big => value.to_be_bytes(),
        });
    }

    fn string(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.bytes.extend(value.as_bytes());
        self.u8(0);
    }

    fn signature(&mut self, value: &str) {
        self.u8(value.len() as u8);
        self.bytes.extend(value.as_bytes());
        self.u8(0);
    }

    fn array(&mut self, element_alignment: usize, elements: impl FnOnce(&mut Self)) {
        self.u32(0);
        let length_at = self.bytes.len() - 4;
        // The padding is there for an empty array too, and is not part of the length.
        self.pad(element_alignment);
        let start = self.bytes.len();
        elements(self);
        let mut length = Wire::new(self.order);
        length.u32((self.bytes.len() - start) as u32);
        self.bytes[length_at..length_at + 4].copy_from_slice(&length.bytes);
    }
}

/// One header field: its code and a variant.
fn field(order: Order, code: u8, signature: &str, value: impl FnOnce(&mut Wire)) -> Vec<u8> {
    let mut wire = Wire::new(order);
    wire.u8(code);
    wire.signature(signature);
    value(&mut wire);
    wire.bytes
}

/// A whole message with a string as its body.
fn message(order: Order, kind: u8, flags: u8, fields: &[Vec<u8>], body: &str) -> Vec<u8> {
    let mut encoded_body = Wire::new(order);
    encoded_body.string(body);

    let mut wire = Wire::new(order);
    wire.u8(match order {
        Order::Little => b'l',
        Order::Big => b'B',
    });
    wire.u8(kind);
    wire.u8(flags);
    wire.u8(1); // protocol version
    wire.u32(encoded_body.bytes.len() as u32);
    wire.u32(1); // serial
    wire.array(8, |wire| {
        for field in fields {
            wire.pad(8);
            wire.bytes.extend(field);
        }
    });
    wire.pad(8);
    wire.bytes.extend(encoded_body.bytes);
    wire.bytes
}

/// The fields of the signal `member`.
fn signal_fields(order: Order, member: &str) -> Vec<Vec<u8>> {
    vec![
        field(order, PATH, "o", |wire| wire.string(OBJECT_PATH)),
        field(order, 2, "s", |wire| wire.string(INTERFACE)),
        field(order, MEMBER, "s", |wire| wire.string(member)),
        field(order, SENDER, "s", |wire| wire.string(":1.7")),
        field(order, SIGNATURE, "g", |wire| wire.signature("s")),
    ]
}

/// The signal `Tested` with one more field at the end.
fn tested_signal(flags: u8, extra: Vec<u8>) -> Vec<u8> {
    let mut fields = signal_fields(Order::Little, "Tested");
    fields.push(extra);
    message(Order::Little, SIGNAL, flags, &fields, "body of Tested")
}

fn unknown_string_field(order: Order, code: u8) -> Vec<u8> {
    field(order, code, "s", |wire| wire.string("not known here"))
}

/// The signal `Tested` with a file descriptor in an unknown field.
fn signal_with_descriptor() -> Vec<u8> {
    let mut fields = signal_fields(Order::Little, "Tested");
    fields.insert(0, field(Order::Little, 10, "h", |wire| wire.u32(0)));
    fields.push(field(Order::Little, UNIX_FDS, "u", |wire| wire.u32(1)));
    message(Order::Little, SIGNAL, 0, &fields, "body of Tested")
}

/// The answer to the method call with the serial `to`.
fn reply(to: u32, body: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let order = Order::Little;
    let mut fields = extra.to_vec();
    fields.extend([
        field(order, REPLY_SERIAL, "u", |wire| wire.u32(to)),
        field(order, SENDER, "s", |wire| {
            wire.string("org.freedesktop.DBus")
        }),
        field(order, SIGNATURE, "g", |wire| wire.signature("s")),
    ]);
    message(order, METHOD_RETURN, 1, &fields, body)
}

/// Writes `bytes` in one piece, together with a file descriptor if there is one.
fn send(mut bus: &UnixStream, bytes: &[u8], file: Option<&File>) {
    let Some(file) = file else {
        bus.write_all(bytes).unwrap();
        return;
    };
    let mut part = libc::iovec {
        iov_base: bytes.as_ptr().cast_mut().cast(),
        iov_len: bytes.len(),
    };
    let mut control = [0u64; 8];
    // SAFETY: `control` is aligned for a control header and larger than one with a single
    // descriptor. All pointers in `message` stay valid until `sendmsg` returns.
    let sent = unsafe {
        let size = size_of::<RawFd>() as libc::c_uint;
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(size) as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(size) as _;
        libc::CMSG_DATA(header)
            .cast::<RawFd>()
            .write_unaligned(file.as_raw_fd());
        libc::sendmsg(bus.as_raw_fd(), &message, 0)
    };
    assert_eq!(sent, bytes.len() as isize);
}

/// Reads one method call of the client and returns its serial.
fn read_call(mut bus: &UnixStream) -> u32 {
    let mut start = [0; 16];
    bus.read_exact(&mut start).unwrap();
    let number = |at: usize| {
        let bytes = start[at..at + 4].try_into().unwrap();
        match start[0] {
            b'l' => u32::from_le_bytes(bytes),
            _ => u32::from_be_bytes(bytes),
        }
    };
    let rest = number(12).next_multiple_of(8) + number(4);
    bus.read_exact(&mut vec![0; rest as usize]).unwrap();
    number(8)
}

fn read_line(mut bus: &UnixStream) -> String {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        let mut byte = [0];
        bus.read_exact(&mut byte).unwrap();
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).unwrap()
}

/// The bus side of the handshake.
///
/// zbus sends `NEGOTIATE_UNIX_FD`, `BEGIN` and the `Hello` call at once. They are answered at
/// once too, followed by `first`.
fn welcome(mut bus: &UnixStream, first: Option<(&[u8], &File)>) {
    let mut zero = [1];
    bus.read_exact(&mut zero).unwrap();
    assert_eq!(zero, [0]);
    assert!(read_line(bus).starts_with("AUTH EXTERNAL "));
    send(bus, b"OK 0123456789abcdef0123456789abcdef\r\n", None);
    assert_eq!(read_line(bus), "NEGOTIATE_UNIX_FD");
    assert_eq!(read_line(bus), "BEGIN");

    let mut answer = b"AGREE_UNIX_FD\r\n".to_vec();
    answer.extend(reply(read_call(bus), ":1.1", &[]));
    if let Some((bytes, _)) = first {
        answer.extend(bytes);
    }
    // The client reads up to 1024 bytes at a time here, so one read gets everything.
    assert!(answer.len() <= 1024);
    send(bus, &answer, first.map(|(_, file)| file));
}

/// Runs `future` on its own thread and waits for it, but not longer than `LIMIT`.
fn within_limit<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || sender.send(zbus::block_on(future)));
    receiver
        .recv_timeout(LIMIT)
        .expect("no result within the time limit")
}

struct Session {
    bus: UnixStream,
    connection: Connection,
    messages: Receiver<zbus::Result<Message>>,
}

impl Session {
    /// Connects a client. `first` arrives in the same read as the end of the handshake.
    fn new(first: Option<(&[u8], &File)>) -> Self {
        let (client, bus) = UnixStream::pair().unwrap();
        bus.set_read_timeout(Some(LIMIT)).unwrap();
        bus.set_write_timeout(Some(LIMIT)).unwrap();
        let connection = thread::scope(|scope| {
            scope.spawn(|| welcome(&bus, first));
            within_limit(async move {
                zbus::connection::Builder::async_io_unix_stream(client)
                    .internal_executor(false)
                    .build()
                    .await
            })
        })
        .unwrap();
        // The connection starts to read only now, so the stream gets every message.
        let mut stream = MessageStream::from(&connection);
        let executor = connection.executor().clone();
        thread::spawn(move || {
            zbus::block_on(async move {
                while !executor.is_empty() {
                    executor.tick().await;
                }
            })
        });
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            zbus::block_on(async move {
                while let Some(message) = next(&mut stream).await {
                    if sender.send(message).is_err() {
                        break;
                    }
                }
            })
        });
        Self {
            bus,
            connection,
            messages,
        }
    }

    /// The next signal, checked against what `signal_fields` and `body` say.
    fn expect_signal(&self, member: &str, body: &str) -> Message {
        let message = loop {
            let message = self
                .messages
                .recv_timeout(LIMIT)
                .expect("no message within the time limit")
                .expect("the connection ended");
            if message.message_type() == Type::Signal {
                break message;
            }
        };
        let header = message.header();
        assert_eq!(header.path().unwrap().as_str(), OBJECT_PATH);
        assert_eq!(header.interface().unwrap().as_str(), INTERFACE);
        assert_eq!(header.member().unwrap().as_str(), member);
        assert_eq!(header.sender().unwrap().as_str(), ":1.7");
        assert_eq!(message.body().deserialize::<String>().unwrap(), body);
        drop(header);
        message
    }

    /// Calls a method that the bus answers with "pong" and the header fields `extra`.
    fn call(&self, extra: &[Vec<u8>]) {
        let (bus, connection) = (&self.bus, self.connection.clone());
        let answer = thread::scope(|scope| {
            scope.spawn(move || {
                let serial = read_call(bus);
                send(bus, &reply(serial, "pong", extra), None);
            });
            within_limit(async move {
                connection
                    .call_method(
                        Some("org.example.Service"),
                        OBJECT_PATH,
                        Some(INTERFACE),
                        "Ping",
                        &(),
                    )
                    .await
            })
        })
        .expect("the method call has no answer");
        assert_eq!(answer.body().deserialize::<String>().unwrap(), "pong");
    }

    /// An ordinary signal arrives and a method call is answered.
    fn expect_working(&self) {
        let fields = signal_fields(Order::Little, "Ordinary");
        let signal = message(Order::Little, SIGNAL, 0, &fields, "body of Ordinary");
        send(&self.bus, &signal, None);
        self.expect_signal("Ordinary", "body of Ordinary");
        self.call(&[]);
    }
}

async fn next(stream: &mut MessageStream) -> Option<zbus::Result<Message>> {
    poll_fn(|context| Pin::new(&mut *stream).poll_next(context)).await
}

/// Sends the signal `Tested` to a new client, which must read it and go on working.
fn arrives(signal: &[u8]) -> Message {
    let session = Session::new(None);
    send(&session.bus, signal, None);
    let message = session.expect_signal("Tested", "body of Tested");
    session.expect_working();
    message
}

/// Sends `signal` to a new client, which must report an error and end the connection.
fn ends_the_connection(signal: &[u8]) {
    let session = Session::new(None);
    send(&session.bus, signal, None);
    assert!(session.messages.recv_timeout(LIMIT).unwrap().is_err());
    assert_eq!(
        session.messages.recv_timeout(LIMIT).unwrap_err(),
        RecvTimeoutError::Disconnected
    );
}

#[test]
fn unknown_field_codes_are_skipped() {
    // 10 is the first free code, 255 the last one.
    for code in [10, 11, 127, 128, 254, 255] {
        println!("code {code}");
        arrives(&tested_signal(0, unknown_string_field(Order::Little, code)));
    }
}

#[test]
fn an_unknown_field_can_hold_a_value_of_any_type() {
    let values: [(&str, fn(&mut Wire)); 8] = [
        ("s", |wire| wire.string("")),
        ("v", |wire| {
            wire.signature("v");
            wire.signature("s");
            wire.string("nested");
        }),
        ("as", |wire| wire.array(4, |_| {})),
        ("at", |wire| wire.array(8, |_| {})),
        ("a{sv}", |wire| wire.array(8, |_| {})),
        ("a{sv}", |wire| {
            wire.array(8, |wire| {
                wire.string("key");
                wire.signature("t");
                wire.u64(1);
                wire.pad(8);
                wire.string("other key");
                wire.signature("s");
                wire.string("value");
            });
        }),
        ("(yt)", |wire| {
            wire.pad(8);
            wire.u8(1);
            wire.u64(2);
        }),
        ("t", |wire| wire.u64(u64::MAX)),
    ];
    for (signature, value) in values {
        println!("type {signature}");
        let unknown = field(Order::Little, 10, signature, value);
        // At the front, so that the known fields come after the value.
        let mut fields = signal_fields(Order::Little, "Tested");
        fields.insert(0, unknown);
        arrives(&message(
            Order::Little,
            SIGNAL,
            0,
            &fields,
            "body of Tested",
        ));
    }
}

#[test]
fn several_unknown_fields_are_skipped_wherever_they_are() {
    let mut fields = signal_fields(Order::Little, "Tested");
    let number = field(Order::Little, 200, "t", |wire| wire.u64(7));
    fields.insert(0, unknown_string_field(Order::Little, 10));
    fields.insert(0, number.clone());
    fields.insert(4, unknown_string_field(Order::Little, 11));
    fields.push(number);
    fields.push(unknown_string_field(Order::Little, 255));
    arrives(&message(
        Order::Little,
        SIGNAL,
        0,
        &fields,
        "body of Tested",
    ));
}

#[test]
fn unknown_flags_are_ignored_and_known_ones_are_read() {
    let fields = signal_fields(Order::Little, "Tested");
    for (flags, known) in [
        (0x08, 0),
        (0x11, 0x01),
        (0x22, 0x02),
        (0x44, 0x04),
        (0x80, 0),
        (0xff, 0x07),
    ] {
        println!("flags {flags:#x}");
        let signal = message(Order::Little, SIGNAL, flags, &fields, "body of Tested");
        let received = arrives(&signal);
        assert_eq!(received.primary_header().flags().bits(), known);
    }
}

#[test]
fn an_unknown_field_and_an_unknown_flag_can_come_together() {
    let signal = tested_signal(0x81, unknown_string_field(Order::Little, 10));
    assert_eq!(arrives(&signal).primary_header().flags().bits(), 0x01);
}

#[test]
fn unknown_fields_and_flags_are_skipped_in_a_big_endian_message() {
    let order = Order::Big;
    let mut fields = signal_fields(order, "Tested");
    fields.insert(0, field(order, 10, "t", |wire| wire.u64(1)));
    fields.push(unknown_string_field(order, 255));
    let signal = message(order, SIGNAL, 0x42, &fields, "body of Tested");
    assert_eq!(arrives(&signal).primary_header().flags().bits(), 0x02);
}

#[test]
fn a_method_call_gets_an_answer_that_has_an_unknown_field() {
    let session = Session::new(None);
    session.call(&[unknown_string_field(Order::Little, 10)]);
    session.expect_working();
}

#[test]
fn an_unknown_field_can_hold_a_file_descriptor() {
    let file = File::open("/dev/null").unwrap();
    let session = Session::new(None);
    send(&session.bus, &signal_with_descriptor(), Some(&file));
    let received = session.expect_signal("Tested", "body of Tested");
    assert_eq!(received.header().unix_fds(), Some(1));
    assert_eq!(received.data().fds().len(), 1);
    session.expect_working();
}

#[test]
fn a_file_descriptor_in_an_unknown_field_can_arrive_with_the_handshake() {
    let file = File::open("/dev/null").unwrap();
    let session = Session::new(Some((&signal_with_descriptor(), &file)));
    let received = session.expect_signal("Tested", "body of Tested");
    assert_eq!(received.header().unix_fds(), Some(1));
    assert_eq!(received.data().fds().len(), 1);
    session.expect_working();
}

#[test]
fn a_message_with_field_code_zero_is_dropped() {
    // zbus 5.19.2 and later drop an invalid message from a bus instead of ending the connection.
    let session = Session::new(None);
    let invalid = tested_signal(0, unknown_string_field(Order::Little, 0));
    send(&session.bus, &invalid, None);
    // The next signal must be the ordinary one, so the invalid one was not delivered.
    session.expect_working();
}

#[test]
fn a_malformed_value_in_an_unknown_field_is_still_an_error() {
    // A string that says it is longer than the whole message.
    let broken = field(Order::Little, 10, "s", |wire| wire.u32(100_000));
    ends_the_connection(&tested_signal(0, broken));
}
