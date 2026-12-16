// SPDX-License-Identifier: Apache-2.0
use crate::compositor::Compositor;
use smithay::{
    reexports::wayland_server::{
        backend::{ClientId, ObjectId},
        protocol::{wl_buffer, wl_shm, wl_shm_pool},
        Client, DataInit, Dispatch, DisplayHandle, Resource,
    },
    wayland::shm::{ShmBufferUserData, ShmPoolUserData, ShmState},
};
use std::{
    any::Any,
    collections::HashMap,
    sync::{Arc, Weak},
};

// Smithay has no pool lifetime hook. Remove these wrappers when it gains one.
#[derive(Default)]
pub(crate) struct Pools {
    objects: HashMap<ObjectId, Arc<ClientId>>,
    clients: HashMap<ClientId, usize>,
    buffers: HashMap<ClientId, usize>,
    total: usize,
    retired: Vec<(ObjectId, Weak<dyn Any + Send + Sync>)>,
}
impl Pools {
    pub(crate) fn reap(&mut self) {
        let mut dead = vec![];
        self.retired.retain(|(id, data)| {
            if data.strong_count() == 0 {
                dead.push(id.clone());
                false
            } else {
                true
            }
        });
        for id in dead {
            self.remove(id);
        }
    }
    fn retire(&mut self, resource: &impl Resource) {
        // A destroyed wl_buffer may still back a synchronized surface commit.
        if let Some(data) = resource.object_data() {
            self.retired.push((resource.id(), Arc::downgrade(data)));
        }
    }
    fn new_object(&self, client: &Client, dh: &DisplayHandle, interface: &str) -> Option<ObjectId> {
        // New<T> hides its ID; the backend already registered the new object.
        let mut new = None;
        let _ = dh.backend_handle().with_all_objects_for(client.id(), |id| {
            if id.interface().name == interface && !self.objects.contains_key(&id) {
                new = Some(id);
            }
        });
        new
    }
    fn remove(&mut self, id: ObjectId) {
        if let Some(owner) = self.objects.remove(&id) {
            if id.interface().name == "wl_buffer" {
                let count = self.buffers.get_mut(&owner).unwrap();
                *count -= 1;
                if *count == 0 {
                    self.buffers.remove(&owner);
                }
            }
            if Arc::strong_count(&owner) == 1 {
                self.total -= 1;
                let count = self.clients.get_mut(&owner).unwrap();
                *count -= 1;
                if *count == 0 {
                    self.clients.remove(&owner);
                }
            }
        }
    }
    pub(crate) fn disconnect(&mut self, client: &ClientId) {
        let ids: Vec<_> = self
            .objects
            .iter()
            .filter(|(_, owner)| owner.as_ref() == client)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.remove(id);
        }
        self.retired.retain(|(id, _)| self.objects.contains_key(id));
    }
}

smithay::reexports::wayland_server::delegate_global_dispatch!(Compositor: [wl_shm::WlShm: ()] => ShmState);

impl Dispatch<wl_shm::WlShm, ()> for Compositor {
    fn request(
        state: &mut Self,
        client: &Client,
        shm: &wl_shm::WlShm,
        request: wl_shm::Request,
        data: &(),
        dh: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, wl_shm::Request::CreatePool { .. }) {
            state.pools.reap();
            // Xwayland represents every X11 app, while the global and byte budgets still apply.
            let pool_limit = if client.get_data::<smithay::xwayland::XWaylandClientData>().is_some() {
                2048
            } else {
                256
            };
            if state.pools.total >= 4096
                || state.pools.clients.get(&client.id()).copied().unwrap_or(0) >= pool_limit
            {
                shm.post_error(wl_shm::Error::InvalidFd, "SHM pool limit exceeded");
                return;
            }
            let Some(id) = state.pools.new_object(client, dh, "wl_shm_pool") else {
                shm.post_error(wl_shm::Error::InvalidFd, "SHM pool object missing");
                return;
            };
            state.pools.objects.insert(id, Arc::new(client.id()));
            *state.pools.clients.entry(client.id()).or_default() += 1;
            state.pools.total += 1;
        }
        <ShmState as Dispatch<wl_shm::WlShm, (), Self>>::request(
            state, client, shm, request, data, dh, init,
        );
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ShmPoolUserData> for Compositor {
    fn request(
        state: &mut Self,
        client: &Client,
        pool: &wl_shm_pool::WlShmPool,
        request: wl_shm_pool::Request,
        data: &ShmPoolUserData,
        dh: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, wl_shm_pool::Request::CreateBuffer { .. }) {
            state.pools.reap();
            if state.pools.buffers.get(&client.id()).copied().unwrap_or(0) >= 4096 {
                pool.post_error(wl_shm::Error::InvalidFd, "SHM buffer limit exceeded");
                return;
            }
            let new = state.pools.new_object(client, dh, "wl_buffer");
            let owner = state.pools.objects.get(&pool.id()).cloned();
            let (Some(id), Some(owner)) = (new, owner) else {
                pool.post_error(
                    wl_shm::Error::InvalidFd,
                    "SHM pool or buffer object missing",
                );
                return;
            };
            state.pools.objects.insert(id, owner);
            *state.pools.buffers.entry(client.id()).or_default() += 1;
        }
        <ShmState as Dispatch<wl_shm_pool::WlShmPool, ShmPoolUserData, Self>>::request(
            state, client, pool, request, data, dh, init,
        );
    }
    fn destroyed(
        state: &mut Self,
        client: ClientId,
        pool: &wl_shm_pool::WlShmPool,
        data: &ShmPoolUserData,
    ) {
        <ShmState as Dispatch<wl_shm_pool::WlShmPool, ShmPoolUserData, Self>>::destroyed(
            state, client, pool, data,
        );
        state.pools.retire(pool);
    }
}

impl Dispatch<wl_buffer::WlBuffer, ShmBufferUserData> for Compositor {
    fn request(
        state: &mut Self,
        client: &Client,
        buffer: &wl_buffer::WlBuffer,
        request: wl_buffer::Request,
        data: &ShmBufferUserData,
        dh: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        <ShmState as Dispatch<wl_buffer::WlBuffer, ShmBufferUserData, Self>>::request(
            state, client, buffer, request, data, dh, init,
        );
    }
    fn destroyed(
        state: &mut Self,
        client: ClientId,
        buffer: &wl_buffer::WlBuffer,
        data: &ShmBufferUserData,
    ) {
        <ShmState as Dispatch<wl_buffer::WlBuffer, ShmBufferUserData, Self>>::destroyed(
            state, client, buffer, data,
        );
        state.pools.retire(buffer);
    }
}
