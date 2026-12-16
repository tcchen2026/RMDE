// SPDX-License-Identifier: Apache-2.0
//! zwp_text_input_v3 with the host as the input method (ime-v1): apps say
//! where their text cursor is, the client composes, and the chosen text
//! comes back as `commit_string`. Smithay's own handler drops every request
//! unless an input-method client runs, so the host keeps the state itself,
//! as `shm.rs` does for pools.
use crate::compositor::Compositor;
use smithay::reexports::{
    wayland_protocols::wp::text_input::zv3::server::{
        zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
        zwp_text_input_v3::{self, ContentPurpose, ZwpTextInputV3},
    },
    wayland_server::{
        protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch,
        New, Resource, Weak,
    },
};

/// What a text field asks for, as ime-v1 names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Purpose {
    #[default]
    Text,
    Password,
    Number,
    Email,
    Url,
    Terminal,
}

impl Purpose {
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Password => "password",
            Self::Number => "number",
            Self::Email => "email",
            Self::Url => "url",
            Self::Terminal => "terminal",
        }
    }

    fn from_wayland(p: ContentPurpose) -> Self {
        match p {
            ContentPurpose::Password | ContentPurpose::Pin => Self::Password,
            ContentPurpose::Digits | ContentPurpose::Number | ContentPurpose::Phone => Self::Number,
            ContentPurpose::Email => Self::Email,
            ContentPurpose::Url => Self::Url,
            ContentPurpose::Terminal => Self::Terminal,
            _ => Self::Text,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct State {
    enabled: bool,
    /// The cursor, in the surface's coordinates.
    rect: Option<(i32, i32, i32, i32)>,
    purpose: Purpose,
}

struct Input {
    object: ZwpTextInputV3,
    pending: State,
    current: State,
    /// Commits so far; `done` echoes it.
    commits: u32,
}

#[derive(Default)]
pub struct TextInputs {
    inputs: Vec<Input>,
    /// The surface with keyboard focus, which text inputs of its client see.
    /// Weak: a closed window's surface, and its pixels, must go.
    focus: Option<Weak<WlSurface>>,
}

impl TextInputs {
    /// Keyboard focus moved: the old client's inputs leave, the new one's enter.
    pub fn focus(&mut self, surface: Option<&WlSurface>) {
        if self.focused().as_ref() == surface {
            return;
        }
        if let Some(old) = self.focus.take().and_then(|f| f.upgrade().ok()) {
            for i in self.inputs.iter_mut().filter(|i| same_client(&i.object, &old)) {
                i.object.leave(&old);
                i.current = State::default();
            }
        }
        if let Some(new) = surface {
            for i in self.inputs.iter().filter(|i| same_client(&i.object, new)) {
                i.object.enter(new);
            }
        }
        self.focus = surface.map(Resource::downgrade);
    }

    fn focused(&self) -> Option<WlSurface> {
        self.focus.as_ref()?.upgrade().ok()
    }

    /// The enabled text field of the focused surface: its cursor (surface
    /// coordinates) and purpose.
    pub fn active(&self) -> Option<((i32, i32, i32, i32), Purpose)> {
        let focus = self.focused()?;
        self.inputs
            .iter()
            .find(|i| same_client(&i.object, &focus) && i.current.enabled)
            .map(|i| (i.current.rect.unwrap_or((0, 0, 1, 1)), i.current.purpose))
    }

    /// Gives `text` to the enabled field; false if there is none.
    pub fn commit(&mut self, text: &str) -> bool {
        let Some(focus) = self.focused() else {
            return false;
        };
        let Some(input) = self
            .inputs
            .iter()
            .find(|i| same_client(&i.object, &focus) && i.current.enabled)
        else {
            return false;
        };
        input.object.commit_string(Some(text.to_owned()));
        input.object.done(input.commits);
        true
    }
}

fn same_client(object: &ZwpTextInputV3, surface: &WlSurface) -> bool {
    object.id().same_client_as(&surface.id())
}

impl GlobalDispatch<ZwpTextInputManagerV3, ()> for Compositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwpTextInputManagerV3>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let object = init.init(id, ());
            let inputs = &mut state.text_inputs;
            if let Some(focus) = inputs.focused().filter(|f| same_client(&object, f)) {
                object.enter(&focus);
            }
            inputs.inputs.push(Input {
                object,
                pending: State::default(),
                current: State::default(),
                commits: 0,
            });
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for Compositor {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let Some(input) = state.text_inputs.inputs.iter_mut().find(|i| i.object == *resource) else {
            return;
        };
        match request {
            // Enabling starts from a fresh state, as the protocol says.
            zwp_text_input_v3::Request::Enable => {
                input.pending = State { enabled: true, ..State::default() }
            }
            zwp_text_input_v3::Request::Disable => input.pending.enabled = false,
            zwp_text_input_v3::Request::SetCursorRectangle { x, y, width, height } => {
                input.pending.rect = Some((x, y, width.max(1), height.max(1)));
            }
            zwp_text_input_v3::Request::SetContentType { purpose, .. } => {
                if let Ok(purpose) = purpose.into_result() {
                    input.pending.purpose = Purpose::from_wayland(purpose);
                }
            }
            zwp_text_input_v3::Request::Commit => {
                input.commits = input.commits.wrapping_add(1);
                input.current = input.pending;
            }
            // Surrounding text and change causes don't cross the wire.
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _: smithay::reexports::wayland_server::backend::ClientId,
        resource: &ZwpTextInputV3,
        _: &(),
    ) {
        state.text_inputs.inputs.retain(|i| i.object != *resource);
    }
}
