// SPDX-License-Identifier: Apache-2.0
use calloop::{
    generic::Generic, Dispatcher, EventLoop, Interest, LoopHandle, Mode, PostAction, Readiness,
    RegistrationToken,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    rc::Rc,
    time::Duration,
};

type Events = Vec<(RawFd, Readiness)>;
type Source<D> = Dispatcher<'static, Generic<OwnedFd>, D>;

pub struct Poller<D: 'static> {
    event_loop: EventLoop<'static, D>,
    sources: BTreeMap<RawFd, (Source<D>, RegistrationToken)>,
    events: Rc<RefCell<Events>>,
    errors: Vec<(RawFd, io::Error)>,
}
impl<D: 'static> Poller<D> {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            event_loop: EventLoop::try_new()?,
            sources: BTreeMap::new(),
            events: Rc::new(RefCell::new(vec![])),
            errors: vec![],
        })
    }
    pub fn handle(&self) -> LoopHandle<'static, D> {
        self.event_loop.handle()
    }
    // Finish borrowing the state's descriptors before dispatching into it.
    pub fn update(&mut self, wanted: &[(BorrowedFd<'_>, Interest)]) {
        let handle = self.event_loop.handle();
        self.errors.clear();
        self.sources.retain(|fd, (_, token)| {
            if wanted.iter().any(|(want, _)| want.as_raw_fd() == *fd) {
                true
            } else {
                handle.remove(*token);
                false
            }
        });
        for (file, interest) in wanted {
            let fd = file.as_raw_fd();
            if let Some((source, token)) = self.sources.get_mut(&fd) {
                let old = source.as_source_ref().interest;
                if old.readable != interest.readable || old.writable != interest.writable {
                    source.as_source_mut().interest = *interest;
                    if let Err(error) = handle.update(token) {
                        source.as_source_mut().interest = old;
                        self.errors.push((fd, error.into()));
                    }
                }
            } else {
                let owned = match file.as_fd().try_clone_to_owned() {
                    Ok(owned) => owned,
                    Err(error) => {
                        self.errors.push((fd, error));
                        continue;
                    }
                };
                let events = self.events.clone();
                let source = Dispatcher::new(
                    Generic::new(owned, *interest, Mode::Level),
                    move |ready, _, _: &mut D| {
                        events.borrow_mut().push((fd, ready));
                        Ok(PostAction::Continue)
                    },
                );
                match handle.register_dispatcher(source.clone()) {
                    Ok(token) => {
                        self.sources.insert(fd, (source, token));
                    }
                    Err(error) => self.errors.push((fd, io::Error::other(error.to_string()))),
                }
            }
        }
    }
    pub fn wait(
        &mut self,
        timeout: Option<Duration>,
        data: &mut D,
    ) -> io::Result<(Events, Vec<(RawFd, io::Error)>)> {
        let errors = std::mem::take(&mut self.errors);
        let timeout = if errors.is_empty() {
            timeout
        } else {
            Some(
                timeout
                    .unwrap_or(Duration::from_millis(100))
                    .min(Duration::from_millis(100)),
            )
        };
        self.events.borrow_mut().clear();
        self.event_loop.dispatch(timeout, data)?;
        let events = std::mem::take(&mut *self.events.borrow_mut());
        Ok((events, errors))
    }
    // Remove the duplicate before the original descriptor can be reused.
    pub fn remove(&mut self, fd: RawFd) {
        if let Some((_, token)) = self.sources.remove(&fd) {
            self.event_loop.handle().remove(token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write, process::Command};
    #[test]
    fn review_poller_dup_failure_still_dispatches_existing_clients() {
        if std::env::var_os("RDEHOST_POLL_EXHAUST_CHILD").is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "poller::tests::review_poller_dup_failure_still_dispatches_existing_clients",
                    "--nocapture",
                ])
                .env("RDEHOST_POLL_EXHAUST_CHILD", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        use calloop::Interest;
        use std::os::{fd::AsRawFd, unix::net::UnixStream};
        let mut poller = Poller::new().unwrap();
        let (read, mut write) = UnixStream::pair().unwrap();
        let (later, _later_write) = UnixStream::pair().unwrap();
        poller.update(&[(read.as_fd(), Interest::READ)]);
        poller.wait(Some(Duration::ZERO), &mut ()).unwrap();
        unsafe {
            let mut limit = std::mem::zeroed::<libc::rlimit>();
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
            limit.rlim_cur = 64;
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
        }
        let mut held = vec![];
        while let Ok(file) = fs::File::open("/dev/null") {
            held.push(file);
        }
        write.write_all(b"x").unwrap();
        let wanted = [
            (read.as_fd(), Interest::READ),
            (later.as_fd(), Interest::READ),
        ];
        poller.update(&wanted);
        let (ready, errors) = poller.wait(Some(Duration::from_secs(1)), &mut ()).unwrap();
        assert!(ready
            .iter()
            .any(|(fd, event)| *fd == read.as_raw_fd() && event.readable));
        assert!(errors
            .iter()
            .any(|(fd, error)| *fd == later.as_raw_fd()
                && error.raw_os_error() == Some(libc::EMFILE)));
        drop(held);
        poller.update(&wanted);
        assert!(poller
            .wait(Some(Duration::ZERO), &mut ())
            .unwrap()
            .1
            .is_empty());
    }

    #[test]
    fn library_sources_and_descriptor_readiness_share_the_same_dispatch() {
        use calloop::channel::{channel, Event};
        use std::os::unix::net::UnixStream;
        let mut poller = Poller::new().unwrap();
        let (sender, receiver) = channel::<u32>();
        poller.handle().insert_source(receiver, |event, _, total: &mut u32| {
            if let Event::Msg(value) = event { *total += value; }
        }).unwrap();
        let (read, mut write) = UnixStream::pair().unwrap();
        poller.update(&[(read.as_fd(), Interest::READ)]);
        sender.send(7).unwrap();
        write.write_all(b"x").unwrap();
        let mut total = 0;
        let (ready, errors) = poller.wait(Some(Duration::from_secs(1)), &mut total).unwrap();
        assert!(errors.is_empty());
        assert_eq!(total, 7);
        assert!(ready.iter().any(|(fd, event)| *fd == read.as_raw_fd() && event.readable));
        poller.update(&[]);
        sender.send(11).unwrap();
        let (ready, errors) = poller.wait(Some(Duration::from_secs(1)), &mut total).unwrap();
        assert!(ready.is_empty() && errors.is_empty());
        assert_eq!(total, 18, "updating host descriptors keeps library sources registered");
    }
}
