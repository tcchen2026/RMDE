// SPDX-License-Identifier: Apache-2.0
use crate::{apps::Notice, shell_catalog::capped};
use rustbus::{
    connection::{
        ll_conn::{SendMessageContext, SendMessageState},
        Error, Timeout,
    },
    message_builder::MarshalledMessage,
    standard_messages, DuplexConn, MessageBuilder, MessageType,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    os::fd::{AsRawFd, BorrowedFd},
    path::Path,
    time::{Duration, Instant},
};

const INTERFACE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";
const LIMIT: usize = 4 * 1024 * 1024;

pub struct Notifications {
    conn: DuplexConn,
    out: VecDeque<MarshalledMessage>,
    progress: Option<SendMessageState>,
    request: std::num::NonZeroU32,
    next_id: u32,
    active: BTreeMap<u32, (String, Instant)>,
}

impl Notifications {
    pub fn connect(path: &Path) -> Result<Self, Error> {
        let mut conn = DuplexConn::connect_to_bus(nix::sys::socket::UnixAddr::new(path).map_err(io::Error::from)?, false)?;
        conn.send_hello(Timeout::Duration(Duration::from_millis(200)))?;
        let message = standard_messages::request_name(INTERFACE.into(), 4);
        let request = conn
            .send
            .send_message(&message)?
            .write(Timeout::Nonblock)
            .map_err(|(context, error)| {
                context.force_finish();
                error
            })?;
        Ok(Self {
            conn,
            out: VecDeque::new(),
            progress: None,
            request,
            next_id: 1,
            active: BTreeMap::new(),
        })
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        // The connection owns this fd until it is removed from the poller.
        unsafe { BorrowedFd::borrow_raw(self.conn.as_raw_fd()) }
    }
    pub fn writable(&self) -> bool {
        !self.out.is_empty()
    }
    pub fn deadline(&self) -> Option<Instant> {
        if self.out.len() == 64 { None }
        else { self.active.values().map(|(_, at)| *at).min() }
    }

    fn queue(&mut self, message: MarshalledMessage) -> Result<(), Error> {
        if self.out.len() == 64 {
            return Err(Error::IoError(io::Error::other(
                "notification reply queue full",
            )));
        }
        self.out.push_back(message);
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Error> {
        while let Some(message) = self.out.front() {
            let context = match self.progress.take() {
                Some(progress) => {
                    SendMessageContext::resume(&mut self.conn.send, message, progress)
                }
                None => self.conn.send.send_message(message)?,
            };
            match context.write(Timeout::Nonblock) {
                Ok(_) => {}
                Err((context, Error::TimedOut)) => {
                    self.progress = Some(context.into_progress());
                    break;
                }
                Err((context, error)) => {
                    context.force_finish();
                    return Err(error);
                }
            };
            self.out.pop_front();
        }
        Ok(())
    }
    fn closed(&mut self, id: u32, reason: u32) -> Result<(), Error> {
        if let Some((sender, _)) = self.active.remove(&id) {
            let mut message = MessageBuilder::new()
                .signal(INTERFACE, "NotificationClosed", OBJECT)
                .to(sender)
                .build();
            message.body.push_param(id)?;
            message.body.push_param(reason)?;
            self.queue(message)?;
        }
        Ok(())
    }

    pub fn dispatch(&mut self, now: Instant) -> Result<Vec<Notice>, Error> {
        self.flush()?;
        let expired: Vec<_> = self
            .active
            .iter()
            .filter_map(|(&id, (_, at))| (*at <= now).then_some(id))
            .take(16.min(64 - self.out.len()))
            .collect();
        for id in expired {
            self.closed(id, 1)?;
        }
        let mut notices = Vec::new();
        // At most 32 KiB per turn; a notification flood must yield to input.
        for _ in 0..64 {
            if self.out.len() > 60 {
                break;
            }
            if self.conn.recv.bytes_needed_for_current_message()? > LIMIT {
                return Err(Error::IoError(io::Error::other(
                    "notification message too large",
                )));
            }
            if !self.conn.recv.buffer_contains_whole_message()? {
                match self.conn.recv.read_once(Timeout::Nonblock) {
                    Ok(()) => {}
                    Err(Error::TimedOut) => break,
                    Err(error) => return Err(error),
                }
            }
            if self.conn.recv.buffer_contains_whole_message()? {
                let call = self.conn.recv.get_next_message(Timeout::Nonblock)?;
                if call.dynheader.response_serial == Some(self.request) {
                    if call.typ != MessageType::Reply
                        || !matches!(call.body.parser().get::<u32>()?, 1 | 4)
                    {
                        return Err(Error::NameTaken);
                    }
                } else if call.typ == MessageType::Call {
                    if let Some(notice) = self.call(call, now)? {
                        notices.push(notice);
                    }
                }
            }
        }
        self.flush()?;
        Ok(notices)
    }

    fn call(&mut self, call: MarshalledMessage, now: Instant) -> Result<Option<Notice>, Error> {
        let member = call.dynheader.member.as_deref().unwrap_or("");
        let mut reply = call.dynheader.make_response();
        let mut notice = None;
        let sig = match member {
            "GetCapabilities" | "GetServerInformation" => "",
            "Notify" => "susssasa{sv}i",
            "CloseNotification" => "u",
            _ => "?",
        };
        if call.dynheader.object.as_deref() != Some(OBJECT)
            || call.dynheader.interface.as_deref() != Some(INTERFACE)
            || sig == "?"
        {
            reply = standard_messages::unknown_method(&call.dynheader);
        } else if call.get_sig() != sig {
            reply = standard_messages::invalid_args(&call.dynheader, Some(sig));
        } else {
            match member {
                "GetCapabilities" => reply.body.push_param(vec!["body"])?,
                "GetServerInformation" => {
                    for value in ["RMDE", "RMDE", env!("CARGO_PKG_VERSION"), "1.2"] {
                        reply.body.push_param(value)?;
                    }
                }
                "CloseNotification" => self.closed(call.body.parser().get::<u32>()?, 3)?,
                "Notify" => {
                    let sender = call.dynheader.sender.clone().unwrap_or_default();
                    let mut parser = call.body.parser();
                    let app = parser.get::<String>()?;
                    let replace = parser.get::<u32>()?;
                    let _icon = parser.get::<String>()?;
                    let summary = parser.get::<String>()?;
                    let body = parser.get::<String>()?;
                    let _actions = parser.get::<Vec<String>>()?;
                    let _hints = parser.get_param()?;
                    let _timeout = parser.get::<i32>()?;
                    let id = if self
                        .active
                        .get(&replace)
                        .is_some_and(|(owner, _)| *owner == sender)
                    {
                        replace
                    } else {
                        while self.active.contains_key(&self.next_id) {
                            self.next_id = self.next_id.wrapping_add(1).max(1);
                        }
                        let id = self.next_id;
                        self.next_id = self.next_id.wrapping_add(1).max(1);
                        id
                    };
                    if self.active.len() >= 128 && !self.active.contains_key(&id) {
                        if let Some(oldest) = self
                            .active
                            .iter()
                            .min_by_key(|(_, (_, at))| *at)
                            .map(|(&id, _)| id)
                        {
                            self.closed(oldest, 1)?;
                        }
                    }
                    // Toasts last five seconds and have no actions or markup.
                    self.active
                        .insert(id, (sender, now + Duration::from_secs(5)));
                    let text = if body.is_empty() {
                        capped(&summary, 4096).to_owned()
                    } else {
                        format!("{}\n{}", capped(&summary, 1024), capped(&body, 3071))
                    };
                    notice = Some(Notice::new("info", &text, Some(&app)));
                    reply.body.push_param(id)?;
                }
                _ => unreachable!(),
            }
        }
        if call.flags & 1 == 0 {
            self.queue(reply)?;
        }
        Ok(notice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        fs,
        process::{Child, Command, Stdio},
        thread,
    };
    struct Bus {
        child: Child,
        directory: std::path::PathBuf,
    }
    impl Bus {
        fn new() -> Self {
            let directory = std::path::PathBuf::from(std::env::var_os("TMPDIR").expect("TMPDIR"))
                .join(format!("notify-{}", std::process::id()));
            fs::create_dir_all(&directory).unwrap();
            let path = directory.join("bus");
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork"])
                .arg(format!("--address=unix:path={}", path.display()))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            let until = Instant::now() + Duration::from_secs(3);
            while !path.exists() {
                assert!(child.try_wait().unwrap().is_none(), "private bus exited");
                assert!(Instant::now() < until, "private bus did not bind");
                thread::sleep(Duration::from_millis(10));
            }
            Self { child, directory }
        }
    }
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn private_bus_serves_notifications_without_blocking() {
        let bus = Bus::new();
        let path = bus.directory.join("bus");
        let mut server = Notifications::connect(&path).unwrap();
        let mut client =
            DuplexConn::connect_to_bus(nix::sys::socket::UnixAddr::new(&path).unwrap(), false)
                .unwrap();
        client
            .send_hello(Timeout::Duration(Duration::from_secs(1)))
            .unwrap();
        let call = |member| {
            MessageBuilder::new()
                .call(member)
                .on(OBJECT)
                .with_interface(INTERFACE)
                .at(INTERFACE)
                .build()
        };
        let mut notices = Vec::new();
        let mut exchange = |message: MarshalledMessage| {
            let serial = client
                .send
                .send_message(&message)
                .unwrap()
                .write_all()
                .unwrap();
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                notices.extend(server.dispatch(Instant::now()).unwrap());
                match client.recv.get_next_message(Timeout::Nonblock) {
                    Ok(reply) if reply.dynheader.response_serial == Some(serial) => break reply,
                    Ok(_) | Err(Error::TimedOut) => {}
                    Err(error) => panic!("{error}"),
                }
                assert!(Instant::now() < until, "notification reply timed out");
                thread::sleep(Duration::from_millis(1));
            }
        };
        let reply = exchange(call("GetCapabilities"));
        assert_eq!(reply.body.parser().get::<Vec<String>>().unwrap(), ["body"]);
        let mut message = call("Notify");
        message.body.push_param("Test app").unwrap();
        message.body.push_param(0u32).unwrap();
        message.body.push_param("").unwrap();
        message.body.push_param("中文").unwrap();
        message.body.push_param("Hello <world>").unwrap();
        message.body.push_param(Vec::<String>::new()).unwrap();
        // Real image-data hints commonly exceed the old 128 KiB limit.
        #[derive(rustbus::Marshal, rustbus::Signature)]
        struct Image {
            width: i32, height: i32, stride: i32, alpha: bool,
            bits: i32, channels: i32, pixels: Vec<u8>,
        }
        let image = Image { width: 512, height: 512, stride: 2048, alpha: true,
            bits: 8, channels: 4, pixels: vec![0; 1024 * 1024] };
        message.body.push_param(HashMap::from([(
            "image-data".to_owned(), rustbus::wire::marshal::traits::Variant(image),
        )])).unwrap();
        message.body.push_param(-1i32).unwrap();
        let reply = exchange(message);
        let id = reply.body.parser().get::<u32>().unwrap();
        assert_ne!(id, 0);
        let mut close = call("CloseNotification");
        close.body.push_param(id).unwrap();
        assert_eq!(exchange(close).typ, MessageType::Reply);
        let mut invalid = call("Notify");
        invalid.body.push_param("wrong").unwrap();
        assert_eq!(exchange(invalid).typ, MessageType::Error);
        drop(exchange);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].text, "中文\nHello <world>");
        assert_eq!(notices[0].display_text(), "Test app: 中文\nHello <world>");
        assert!(server.active.is_empty());
        assert!(server.dispatch(Instant::now()).unwrap().is_empty());
        let mut duplicate = Notifications::connect(&path).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match duplicate.dispatch(Instant::now()) {
                Err(Error::NameTaken) => break,
                Ok(_) => {},
                Err(error) => panic!("{error}"),
            }
            assert!(Instant::now() < until, "the second service did not report NameTaken");
            thread::sleep(Duration::from_millis(1));
        }
    }
}
