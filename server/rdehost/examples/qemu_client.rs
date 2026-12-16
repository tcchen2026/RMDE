// SPDX-License-Identifier: Apache-2.0
// A tiny ARM Wayland app: paint two colors, then repaint on an A key press.
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use std::{
    collections::VecDeque,
    fs::File,
    io::{IoSlice, IoSliceMut, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::FileExt, net::UnixStream},
    },
    path::Path,
    time::Duration,
};

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn text(value: &str) -> Vec<u32> {
    let mut bytes = value.as_bytes().to_vec();
    bytes.resize((value.len() + 4) & !3, 0);
    let mut result = vec![value.len() as u32 + 1];
    result.extend(bytes.chunks_exact(4).map(|b| word(b, 0)));
    result
}
fn packet(object: u32, opcode: u16, args: &[u32]) -> Vec<u8> {
    [
        object,
        ((8 + args.len() * 4) as u32) << 16 | u32::from(opcode),
    ]
    .iter()
    .chain(args)
    .flat_map(|n| n.to_ne_bytes())
    .collect()
}
struct Event {
    object: u32,
    opcode: u16,
    args: Vec<u8>,
}
struct Client {
    stream: UnixStream,
    bytes: Vec<u8>,
    fds: VecDeque<OwnedFd>,
    keymap: bool,
}
impl Client {
    fn request(&mut self, object: u32, opcode: u16, args: &[u32]) {
        self.stream
            .write_all(&packet(object, opcode, args))
            .unwrap();
    }
    fn next(&mut self) -> Event {
        loop {
            if self.bytes.len() >= 8 {
                let head = word(&self.bytes, 4);
                let size = (head >> 16) as usize;
                assert!((8..=65536).contains(&size));
                if self.bytes.len() >= size {
                    let event = Event {
                        object: word(&self.bytes, 0),
                        opcode: head as u16,
                        args: self.bytes[8..size].to_vec(),
                    };
                    self.bytes.drain(..size);
                    assert!(
                        !(event.object == 1 && event.opcode == 0),
                        "Wayland error: {:?}",
                        event.args
                    );
                    if event.object == 6 && event.opcode == 0 {
                        self.request(6, 3, &[word(&event.args, 0)]); // xdg_wm_base.pong
                        continue;
                    }
                    if event.object == 8 && event.opcode == 0 {
                        assert_eq!(word(&event.args, 0), 1);
                        let mut map = vec![0; word(&event.args, 4) as usize];
                        File::from(self.fds.pop_front().unwrap())
                            .read_exact_at(&mut map, 0)
                            .unwrap();
                        assert!(map.starts_with(b"xkb_keymap"));
                        assert!(String::from_utf8_lossy(&map).contains("xkb_symbols"));
                        self.keymap = true;
                        println!("keymap {} bytes", map.len());
                        continue;
                    }
                    return event;
                }
            }
            let mut bytes = [0; 8192];
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
            let mut ancillary = RecvAncillaryBuffer::new(&mut space);
            let read = rustix::net::recvmsg(
                &self.stream,
                &mut [IoSliceMut::new(&mut bytes)],
                &mut ancillary,
                RecvFlags::CMSG_CLOEXEC,
            )
            .unwrap();
            assert!(read.bytes > 0, "Wayland connection closed");
            self.bytes.extend_from_slice(&bytes[..read.bytes]);
            for message in ancillary.drain() {
                if let RecvAncillaryMessage::ScmRights(fds) = message {
                    self.fds.extend(fds);
                }
            }
        }
    }
    fn paint(&mut self, file: &File, changed: bool) {
        let colors: [u32; 2] = if changed {
            [0x000000ff, 0x00ffffff]
        } else {
            [0x00ff0000, 0x0000ff00]
        };
        let pixels: Vec<u8> = (0..64 * 32)
            .flat_map(|i| colors[(i % 64 >= 32) as usize].to_ne_bytes())
            .collect();
        file.write_all_at(&pixels, 0).unwrap();
        self.request(9, 1, &[13, 0, 0]); // wl_surface.attach
        self.request(9, 2, &[0, 0, 64, 32]); // damage
        self.request(9, 6, &[]); // commit
    }
}

fn main() {
    let path = Path::new(&std::env::var_os("XDG_RUNTIME_DIR").unwrap())
        .join(std::env::var_os("WAYLAND_DISPLAY").unwrap());
    let stream = UnixStream::connect(path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut client = Client {
        stream,
        bytes: vec![],
        fds: VecDeque::new(),
        keymap: false,
    };
    client.request(1, 1, &[2]); // get_registry
    client.request(1, 0, &[3]); // sync
    let mut globals = vec![];
    loop {
        let event = client.next();
        if event.object == 3 {
            break;
        }
        if event.object == 2 && event.opcode == 0 {
            let length = word(&event.args, 4) as usize;
            let name = std::str::from_utf8(&event.args[8..8 + length - 1])
                .unwrap()
                .to_owned();
            globals.push((
                word(&event.args, 0),
                name,
                word(&event.args, 8 + (length + 3) / 4 * 4),
            ));
        }
    }
    for (interface, object, version) in [
        ("wl_compositor", 4, 4),
        ("wl_shm", 5, 1),
        ("xdg_wm_base", 6, 1),
        ("wl_seat", 7, 5),
    ] {
        let (name, _, available) = globals
            .iter()
            .find(|(_, name, _)| name == interface)
            .unwrap();
        let mut args = vec![*name];
        args.extend(text(interface));
        args.extend([version.min(*available), object]);
        client.request(2, 0, &args); // registry.bind
    }
    client.request(7, 1, &[8]); // get_keyboard
    client.request(4, 0, &[9]); // create_surface
    client.request(6, 2, &[10, 9]); // get_xdg_surface
    client.request(10, 1, &[11]); // get_toplevel
    client.request(11, 2, &text("ARMv6 pixels")); // set_title
    client.request(9, 6, &[]);
    loop {
        let event = client.next();
        if event.object == 10 && event.opcode == 0 {
            client.request(10, 4, &[word(&event.args, 0)]); // ack_configure
            break;
        }
    }
    let file = File::from(
        rustix::fs::memfd_create(c"qemu-pixels", rustix::fs::MemfdFlags::CLOEXEC).unwrap(),
    );
    file.set_len(64 * 32 * 4).unwrap();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    let fds = [file.as_fd()];
    assert!(ancillary.push(SendAncillaryMessage::ScmRights(&fds)));
    let request = packet(5, 0, &[12, 64 * 32 * 4]); // create_pool, fd in SCM_RIGHTS
    assert_eq!(
        rustix::net::sendmsg(
            &client.stream,
            &[IoSlice::new(&request)],
            &mut ancillary,
            SendFlags::NOSIGNAL
        )
        .unwrap(),
        request.len()
    );
    client.request(12, 0, &[13, 0, 64, 32, 64 * 4, 1]); // create_buffer, XRGB8888
    client.request(12, 1, &[]); // destroy_pool; the buffer still owns its mapping
    client.paint(&file, false);
    let mut released = false;
    loop {
        let event = client.next();
        if event.object == 13 && event.opcode == 0 {
            released = true;
            assert!(client.keymap);
            println!("released");
            std::io::stdout().flush().unwrap();
        } else if event.object == 8
            && event.opcode == 3
            && word(&event.args, 8) == 30
            && word(&event.args, 12) == 1
        {
            assert!(released);
            released = false;
            client.paint(&file, true);
        }
    }
}
