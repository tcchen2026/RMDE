// SPDX-License-Identifier: Apache-2.0
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tungstenite::{
    handshake::{
        machine::TryParse,
        server::{create_response, write_response, Request},
    },
    protocol::{Role, WebSocketConfig},
    WebSocket,
};

type Socket = WebSocket<TcpStream>;

struct Pending {
    stream: Option<TcpStream>,
    data: Vec<u8>,
    response: Option<Vec<u8>>,
    offset: usize,
    deadline: Instant,
    busy_since: Option<Instant>,
    reserved: bool,
    occupied: Arc<AtomicBool>,
}

impl Pending {
    fn new(stream: TcpStream, occupied: Arc<AtomicBool>) -> Self {
        Self {
            stream: Some(stream),
            data: vec![],
            response: None,
            offset: 0,
            deadline: Instant::now() + Duration::from_secs(1),
            busy_since: None,
            reserved: false,
            occupied,
        }
    }
    /// True until the peer sends its first byte (or after it closed).
    fn silent(&self) -> bool {
        self.response.is_none()
            && self.data.is_empty()
            && !matches!(self.stream.as_ref().map(|s| s.peek(&mut [0])), Some(Ok(n)) if n > 0)
    }

    fn tick(&mut self, secret: &[u8; 64]) -> io::Result<Option<Socket>> {
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if self.response.is_none() {
            let mut bytes = [0u8; 4096];
            match self.stream.as_mut().unwrap().read(&mut bytes) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.data.extend_from_slice(&bytes[..n]),
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
            let parsed = Request::try_parse(&self.data).map_err(io::Error::other)?;
            let Some((size, request)) = parsed else {
                if self.data.len() >= 16384 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return Ok(None);
            };
            if size > 16384 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let supplied = request
                .uri()
                .query()
                .and_then(|q| q.strip_prefix("token="))
                .unwrap_or("");
            let authorized = super::control::token_matches(supplied.as_bytes(), secret)
                && request.uri().path() == "/";
            // Validate the upgrade before reserving the one controller slot.
            let response = create_response(&request).map_err(io::Error::other)?;
            let code = if !authorized {
                Some(401)
            } else {
                if self
                    .occupied
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    self.reserved = true;
                    None
                } else {
                    let since = self.busy_since.get_or_insert_with(Instant::now);
                    if since.elapsed() < Duration::from_millis(100) {
                        return Ok(None);
                    }
                    Some(409)
                }
            };
            let mut reply = vec![];
            if let Some(code) = code {
                write!(
                    &mut reply,
                    "HTTP/1.1 {code} {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    if code == 401 {
                        "Unauthorized"
                    } else {
                        "Conflict"
                    }
                )?;
            } else {
                write_response(&mut reply, &response).map_err(io::Error::other)?;
            }
            self.data.drain(..size);
            self.response = Some(reply);
        }
        let reply = self.response.as_ref().unwrap();
        match self.stream.as_mut().unwrap().write(&reply[self.offset..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => self.offset += n,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                return Ok(None)
            }
            Err(e) => return Err(e),
        }
        if self.offset < reply.len() {
            return Ok(None);
        }
        if !self.reserved {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(1 << 20))
            .max_frame_size(Some(1 << 20))
            .write_buffer_size(0)
            .max_write_buffer_size(64 << 20);
        let socket = WebSocket::from_partially_read(
            self.stream.take().unwrap(),
            std::mem::take(&mut self.data),
            Role::Server,
            Some(config),
        );
        self.reserved = false;
        Ok(Some(socket))
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if self.reserved {
            self.occupied.store(false, Ordering::Release);
        }
    }
}

struct Shared {
    pending: Mutex<VecDeque<Pending>>,
    changed: Condvar,
    stop: AtomicBool,
}

pub struct Listener {
    address: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
    handshakes: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn start(
        listener: TcpListener,
        secret: [u8; 64],
        occupied: Arc<AtomicBool>,
        send: mpsc::SyncSender<Socket>,
        wake: Arc<crate::wake::Wake>,
    ) -> io::Result<Self> {
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            pending: Mutex::new(VecDeque::new()),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let mut result = Self {
            address,
            shared: shared.clone(),
            accept: None,
            handshakes: None,
        };
        let pending = shared.clone();
        let busy = occupied.clone();
        result.handshakes = Some(
            thread::Builder::new()
                .name("rdeclient-control-handshake".into())
                .spawn(move || {
                    let mut list = pending.pending.lock().unwrap();
                    while !pending.stop.load(Ordering::Acquire) {
                        let mut i = 0;
                        while i < list.len() {
                            match list[i].tick(&secret) {
                                Ok(Some(socket)) => {
                                    list.remove(i);
                                    if send.try_send(socket).is_err() {
                                        busy.store(false, Ordering::Release);
                                    } else {
                                        wake.notify();
                                    }
                                }
                                Ok(None) => i += 1,
                                Err(_) => {
                                    list.remove(i);
                                }
                            }
                        }
                        list = if list.is_empty() {
                            pending.changed.wait(list).unwrap()
                        } else {
                            pending
                                .changed
                                .wait_timeout(list, Duration::from_millis(5))
                                .unwrap()
                                .0
                        };
                    }
                    list.clear();
                })?,
        );
        result.accept = Some(
            thread::Builder::new()
                .name("rdeclient-control-accept".into())
                .spawn(move || {
                    while !shared.stop.load(Ordering::Acquire) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                if shared.stop.load(Ordering::Acquire) {
                                    break;
                                }
                                if stream.set_nonblocking(true).is_err()
                                    || stream.set_nodelay(true).is_err()
                                {
                                    continue;
                                }
                                let mut pending = shared.pending.lock().unwrap();
                                if pending.len() == 16 {
                                    // A flood of idle connects must not evict the controller.
                                    let silent = pending.iter().position(Pending::silent);
                                    pending.remove(silent.unwrap_or(0));
                                }
                                pending.push_back(Pending::new(stream, occupied.clone()));
                                shared.changed.notify_one();
                            }
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                            Err(_) => thread::sleep(Duration::from_millis(20)),
                        }
                    }
                })?,
        );
        Ok(result)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Serialize the stop flag with the condition-variable wait.
        {
            let _pending = self.shared.pending.lock().unwrap();
            self.shared.stop.store(true, Ordering::Release);
            self.shared.changed.notify_all();
        }
        let _ = TcpStream::connect(self.address);
        if let Some(worker) = self.accept.take() {
            let _ = worker.join();
        }
        if let Some(worker) = self.handshakes.take() {
            let _ = worker.join();
        }
    }
}
