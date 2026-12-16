// SPDX-License-Identifier: Apache-2.0
//! A small SFTP v3 client over OpenSSH's subsystem pipes. Paths are
//! length-prefixed strings. Only requests for data are pipelined.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    time::{Duration, Instant},
};

const INIT: u8 = 1;
const VERSION: u8 = 2;
const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const FSTAT: u8 = 8;
const REMOVE: u8 = 13;
const RENAME: u8 = 18;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const ATTRS: u8 = 105;

const FXF_READ: u32 = 1;
const FXF_WRITE: u32 = 2;
const FXF_CREATE: u32 = 8;
const FXF_EXCL: u32 = 32;
const PERMISSIONS: u32 = 4;
const WINDOW: usize = 8;
const MAX_PACKET: usize = 256 * 1024;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid SFTP response.")
}

fn string(data: &[u8]) -> Vec<u8> {
    let mut field = Vec::with_capacity(4 + data.len());
    field.extend((data.len() as u32).to_be_bytes());
    field.extend(data);
    field
}

fn take_u32(input: &mut &[u8]) -> io::Result<u32> {
    let bytes = input.split_off(..4).ok_or_else(invalid)?;
    Ok(u32::from_be_bytes(bytes.try_into().unwrap()))
}

fn take_string(input: &mut &[u8]) -> io::Result<Vec<u8>> {
    let count = take_u32(input)? as usize;
    Ok(input.split_off(..count).ok_or_else(invalid)?.to_vec())
}

struct Packet {
    kind: u8,
    id: u32,
    body: Vec<u8>,
}

impl Packet {
    fn expect(self, kind: u8) -> io::Result<Vec<u8>> {
        if self.kind == STATUS {
            let status = take_u32(&mut &self.body[..])?;
            return match status {
                0 if kind == STATUS => Ok(vec![]),
                1 => Err(io::ErrorKind::UnexpectedEof.into()),
                2 => Err(io::ErrorKind::NotFound.into()),
                3 => Err(io::ErrorKind::PermissionDenied.into()),
                4 => Err(io::Error::other(
                    "The SFTP server could not complete the operation.",
                )),
                8 => Err(io::ErrorKind::Unsupported.into()),
                _ => Err(invalid()),
            };
        }
        if self.kind != kind {
            return Err(invalid());
        }
        Ok(self.body)
    }
}

pub(crate) struct Sftp<R, W> {
    input: R,
    output: W,
    id: u32,
    rate: u32,
}

impl<R: Read, W: Write> Sftp<R, W> {
    pub(crate) fn connect(input: R, output: W, rate: u32) -> io::Result<Self> {
        let mut s = Self {
            input,
            output,
            id: 0,
            rate: rate.max(2048),
        };
        s.output.write_all(&[0, 0, 0, 5, INIT, 0, 0, 0, 3])?;
        s.output.flush()?;
        let version = s.packet().map_err(|_| {
            io::Error::other(
                "Cannot start SFTP. Check that the SSH server enables the SFTP subsystem.",
            )
        })?;
        if version.kind != VERSION || version.id != 3 {
            return Err(io::Error::other(
                "The SSH server does not support SFTP version 3.",
            ));
        }
        Ok(s)
    }

    fn packet(&mut self) -> io::Result<Packet> {
        let mut bytes = [0; 4];
        self.input.read_exact(&mut bytes)?;
        let len = u32::from_be_bytes(bytes) as usize;
        if !(5..=MAX_PACKET).contains(&len) {
            return Err(invalid());
        }
        let mut buf = vec![0; len];
        self.input.read_exact(&mut buf)?;
        let mut body = &buf[1..];
        let id = take_u32(&mut body)?;
        Ok(Packet {
            kind: buf[0],
            id,
            body: body.to_vec(),
        })
    }

    fn send(&mut self, kind: u8, body: &[u8]) -> io::Result<u32> {
        self.id = self.id.checked_add(1).ok_or_else(invalid)?;
        let mut p = Vec::with_capacity(body.len() + 9);
        p.extend((body.len() as u32 + 5).to_be_bytes());
        p.push(kind);
        p.extend(self.id.to_be_bytes());
        p.extend(body);
        self.output.write_all(&p)?;
        self.output.flush()?;
        Ok(self.id)
    }

    fn call(&mut self, kind: u8, body: &[u8], response: u8) -> io::Result<Vec<u8>> {
        let id = self.send(kind, body)?;
        let p = self.packet()?;
        if p.id != id {
            return Err(invalid());
        }
        p.expect(response)
    }

    fn open(&mut self, path: &str, create: bool) -> io::Result<Vec<u8>> {
        let mut request = string(path.as_bytes());
        if create {
            request.extend((FXF_WRITE | FXF_CREATE | FXF_EXCL).to_be_bytes());
            request.extend(PERMISSIONS.to_be_bytes());
            request.extend(0o600u32.to_be_bytes());
        } else {
            request.extend(FXF_READ.to_be_bytes());
            request.extend(0u32.to_be_bytes());
        }
        let reply = self.call(OPEN, &request, HANDLE)?;
        let mut fields = reply.as_slice();
        let handle = take_string(&mut fields)?;
        if handle.len() > 256 || !fields.is_empty() {
            return Err(invalid());
        }
        Ok(string(&handle))
    }

    fn file_size(&mut self, kind: u8, field: &[u8]) -> io::Result<u64> {
        let reply = self.call(kind, field, ATTRS)?;
        let mut fields = reply.as_slice();
        let flags = take_u32(&mut fields)?;
        if flags & (1 | PERMISSIONS) != (1 | PERMISSIONS) {
            return Err(invalid());
        }
        let size = u64::from_be_bytes(
            fields
                .split_off(..8)
                .ok_or_else(invalid)?
                .try_into()
                .unwrap(),
        );
        if flags & 2 != 0 {
            fields.split_off(..8).ok_or_else(invalid)?;
        }
        if take_u32(&mut fields)? & 0o170000 != 0o100000 {
            return Err(io::Error::other(
                "Select a regular file. Folders and links cannot be transferred.",
            ));
        }
        Ok(size)
    }

    pub(crate) fn download(
        &mut self,
        path: &str,
        file: &mut File,
        mut progress: impl FnMut(u64, u64) -> io::Result<()>,
    ) -> io::Result<()> {
        let size = self.file_size(LSTAT, &string(path.as_bytes()))?;
        let handle = self.open(path, false)?;
        if self.file_size(FSTAT, &handle)? != size {
            return Err(io::Error::other("The remote file changed."));
        }
        self.copy(&handle, file, size, false, |n| progress(n, size))?;
        if self.file_size(FSTAT, &handle)? != size {
            return Err(io::Error::other("The remote file changed during transfer."));
        }
        self.call(CLOSE, &handle, STATUS)?;
        Ok(())
    }

    pub(crate) fn upload(
        &mut self,
        folder: &str,
        name: &str,
        file: &mut File,
        size: u64,
        mut progress: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
        let folder = folder.trim_end_matches('/');
        let tmp = format!("{folder}/.rmde-{:032x}.part", u128::from_be_bytes(random));
        let handle = self.open(&tmp, true)?;
        let result = (|| {
            self.copy(&handle, file, size, true, &mut progress)?;
            if file.metadata()?.len() != size {
                return Err(io::Error::other("The local file changed during transfer."));
            }
            self.call(CLOSE, &handle, STATUS)?;
            progress(size)?;
            self.publish(&tmp, folder, name, &mut progress, size)
        })();
        if result.is_err() {
            // A cancelled write can leave earlier status replies in the pipe.
            if let Ok(id) = self.send(REMOVE, &string(tmp.as_bytes())) {
                for _ in 0..=WINDOW {
                    match self.packet() {
                        Ok(p) if p.id != id => continue,
                        _ => break,
                    }
                }
            }
        }
        result
    }

    fn publish(
        &mut self,
        tmp: &str,
        folder: &str,
        name: &str,
        progress: &mut impl FnMut(u64) -> io::Result<()>,
        size: u64,
    ) -> io::Result<()> {
        // Standard v3 RENAME refuses to overwrite. Do not use posix-rename.
        let split = name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len());
        let (stem, suffix) = name.split_at(split);
        for i in 1..=1000 {
            progress(size)?;
            let path = if i == 1 {
                format!("{folder}/{name}")
            } else {
                format!("{folder}/{stem} ({i}){suffix}")
            };
            let new = string(path.as_bytes());
            let mut args = string(tmp.as_bytes());
            args.extend_from_slice(&new);
            match self.call(RENAME, &args, STATUS) {
                Ok(_) => return Ok(()),
                Err(e)
                    if e.kind() == io::ErrorKind::Other
                        && self.call(LSTAT, &new, ATTRS).is_ok() => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Too many files with this name.",
        ))
    }

    fn copy(
        &mut self,
        handle: &[u8],
        file: &mut File,
        size: u64,
        upload: bool,
        mut progress: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut flight = Vec::new();
        let chunk = (self.rate as usize / 32).clamp(64, 32768);
        let mut buffer = vec![0; chunk];
        let (mut issued, mut done) = (0u64, 0u64);
        let mut next = Instant::now();
        while done < size {
            while flight.len() < WINDOW && issued < size {
                progress(done)?;
                let start = Instant::now();
                std::thread::sleep(next.saturating_duration_since(start));
                let n = (size - issued).min(chunk as u64) as usize;
                let mut args = handle.to_vec();
                args.extend(issued.to_be_bytes());
                args.extend((n as u32).to_be_bytes());
                if upload {
                    file.read_exact(&mut buffer[..n])?;
                    args.extend_from_slice(&buffer[..n]);
                }
                let id = self.send(if upload { WRITE } else { READ }, &args)?;
                flight.push((id, issued, n));
                issued += n as u64;
                next = start.max(next) + Duration::from_secs_f64(n as f64 / self.rate as f64);
            }
            let p = self.packet()?;
            let i = flight
                .iter()
                .position(|&(id, _, _)| id == p.id)
                .ok_or_else(invalid)?;
            let (_, offset, n) = flight.swap_remove(i);
            if upload {
                p.expect(STATUS)?;
                done += n as u64;
            } else {
                let reply = p.expect(DATA)?;
                let mut fields = reply.as_slice();
                let data = take_string(&mut fields)?;
                if !fields.is_empty() || data.is_empty() || data.len() > n {
                    return Err(invalid());
                }
                file.seek(SeekFrom::Start(offset))?;
                file.write_all(&data)?;
                done += data.len() as u64;
                if data.len() < n {
                    let mut args = handle.to_vec();
                    args.extend((offset + data.len() as u64).to_be_bytes());
                    args.extend(((n - data.len()) as u32).to_be_bytes());
                    flight.push((
                        self.send(READ, &args)?,
                        offset + data.len() as u64,
                        n - data.len(),
                    ));
                }
            }
            progress(done)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(kind: u8, id: u32, fields: &[u8]) -> Vec<u8> {
        let mut packet = vec![kind];
        packet.extend(id.to_be_bytes());
        packet.extend(fields);
        string(&packet)
    }

    fn attrs(size: u64, mode: u32) -> Vec<u8> {
        let mut fields = (1 | PERMISSIONS).to_be_bytes().to_vec();
        fields.extend(size.to_be_bytes());
        fields.extend(mode.to_be_bytes());
        fields
    }

    #[test]
    fn downloads_reassemble_short_and_out_of_order_replies() {
        let data: Vec<u8> = (0..68).collect();
        let regular = attrs(68, 0o100600);
        let replies = [
            response(VERSION, 3, &[]),
            response(ATTRS, 1, &regular),
            response(HANDLE, 2, &string(b"h")),
            response(ATTRS, 3, &regular),
            response(DATA, 5, &string(&data[64..])),
            response(DATA, 4, &string(&data[..21])),
            response(DATA, 6, &string(&data[21..64])),
            response(ATTRS, 7, &regular),
            response(STATUS, 8, &[0; 4]),
        ]
        .concat();
        let mut client = Sftp::connect(replies.as_slice(), vec![], 2048).unwrap();
        let mut local = tempfile::tempfile().unwrap();
        let mut count = 0;
        client
            .download("/some file", &mut local, |n, total| {
                assert!(count <= n && n <= total);
                count = n;
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 68);
        local.rewind().unwrap();
        let mut copy = vec![];
        local.read_to_end(&mut copy).unwrap();
        assert_eq!(copy, data);
    }

    #[test]
    fn malformed_responses_never_expand_the_approved_download() {
        for bytes in [
            vec![],
            response(VERSION, 4, &[]),
            (u32::MAX).to_be_bytes().to_vec(),
        ] {
            assert!(Sftp::connect(bytes.as_slice(), vec![], 4096).is_err());
        }
        for bad in [
            response(DATA, 4, &string(b"too long")),
            response(DATA, 4, &string(b"")),
            response(DATA, 5, &string(b"n")),
            response(DATA, 4, &[0, 0, 0, 1, b'n', 0]),
            response(STATUS, 4, &[0, 0, 0, 1]),
        ] {
            let regular = attrs(1, 0o100600);
            let replies = [
                response(VERSION, 3, &[]),
                response(ATTRS, 1, &regular),
                response(HANDLE, 2, &string(b"h")),
                response(ATTRS, 3, &regular),
                bad,
            ]
            .concat();
            let mut client = Sftp::connect(replies.as_slice(), vec![], 4096).unwrap();
            let mut local = tempfile::tempfile().unwrap();
            assert!(client.download("/one", &mut local, |_, _| Ok(())).is_err());
            assert_eq!(local.metadata().unwrap().len(), 0);
        }
    }

    #[test]
    fn links_and_special_files_are_rejected_before_opening() {
        for mode in [0o120777, 0o040755, 0o010600, 0o020600] {
            let replies = [
                response(VERSION, 3, &[]),
                response(ATTRS, 1, &attrs(32, mode)),
            ]
            .concat();
            let mut client = Sftp::connect(replies.as_slice(), vec![], 4096).unwrap();
            let mut local = tempfile::tempfile().unwrap();
            assert!(client.download("/item", &mut local, |_, _| Ok(())).is_err());
            assert_eq!(client.id, 1);
        }
    }

    #[test]
    fn cancelling_a_write_removes_just_the_exclusive_staging_file() {
        let replies = [
            response(VERSION, 3, &[]),
            response(HANDLE, 1, &string(b"handle")),
            response(STATUS, 2, &[0; 4]),
            response(STATUS, 3, &[0; 4]),
        ]
        .concat();
        let mut client = Sftp::connect(replies.as_slice(), vec![], 4096).unwrap();
        let mut local = tempfile::tempfile().unwrap();
        local.write_all(b"data").unwrap();
        local.rewind().unwrap();
        let result = client.upload("/a folder", "file", &mut local, 4, |n| {
            if n == 0 {
                Ok(())
            } else {
                Err(io::ErrorKind::ConnectionAborted.into())
            }
        });
        assert!(result.is_err());
        let mut sent = &client.output[9..];
        let req = take_string(&mut sent).unwrap();
        assert_eq!(req[0], OPEN);
        let mut fields = &req[5..];
        let path = take_string(&mut fields).unwrap();
        assert!(path.starts_with(b"/a folder/.rmde-") && path.ends_with(b".part"));
        assert_eq!(
            take_u32(&mut fields).unwrap(),
            FXF_WRITE | FXF_CREATE | FXF_EXCL
        );
        assert_eq!(take_u32(&mut fields).unwrap(), PERMISSIONS);
        assert_eq!(take_u32(&mut fields).unwrap(), 0o600);
        assert_eq!(take_string(&mut sent).unwrap()[0], WRITE);
        assert_eq!(sent, response(REMOVE, 3, &string(&path)));
    }
}
