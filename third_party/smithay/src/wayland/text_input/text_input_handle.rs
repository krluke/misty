use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tracing::debug;
use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3,
};
use wayland_server::backend::{ClientId, ObjectId};
use wayland_server::{protocol::wl_surface::WlSurface, Dispatch, Resource};

use crate::input::SeatHandler;
use crate::utils::{Logical, Rectangle};
use crate::wayland::input_method::InputMethodHandle;

use super::TextInputManagerState;

#[derive(Default, Debug)]
pub(crate) struct TextInput {
    instances: Vec<Instance>,
    focus: Option<WlSurface>,
    /// Monotonically changing focus-session identifier.
    ///
    /// The object identity of a surface is not enough: `set_focus(None)` and a
    /// later `set_focus(Some(same_surface))` are different protocol sessions.
    /// Per-instance entered state is tagged with this generation.
    focus_generation: u64,
    active_text_input_id: Option<ObjectId>,
    /// While set, ordinary keyboard-focus changes do not update text-input
    /// focus. This lets a compositor route text input independently from the
    /// application keyboard focus.
    keyboard_focus_override: Option<WlSurface>,
}

impl TextInput {
    fn with_focused_client_all_text_inputs<F>(&mut self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface, u32),
    {
        if let Some(surface) = self.focus.as_ref().filter(|surface| surface.is_alive()) {
            for text_input in self.instances.iter() {
                let instance_id = text_input.instance.id();
                if instance_id.same_client_as(&surface.id()) {
                    f(&text_input.instance, surface, text_input.serial);
                }
            }
        };
    }

    fn with_active_text_input<F>(&mut self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface, u32),
    {
        let active_id = match &self.active_text_input_id {
            Some(active_text_input_id) => active_text_input_id,
            None => return,
        };

        let surface = match self.focus.as_ref().filter(|surface| surface.is_alive()) {
            Some(surface) => surface,
            None => return,
        };

        let surface_id = surface.id();
        if let Some(text_input) = self
            .instances
            .iter()
            .filter(|instance| instance.instance.id().same_client_as(&surface_id))
            .find(|instance| &instance.instance.id() == active_id)
        {
            f(&text_input.instance, surface, text_input.serial);
        }
    }
}

/// Handle to text input instances
#[derive(Default, Debug, Clone)]
pub struct TextInputHandle {
    pub(crate) inner: Arc<Mutex<TextInput>>,
    /// Prevents a re-entrant focus transition from interleaving protocol
    /// events with the transition already in progress.
    transitioning: Arc<AtomicBool>,
}

impl TextInputHandle {
    pub(super) fn add_instance(&self, instance: &ZwpTextInputV3) {
        let mut inner = self.inner.lock().unwrap();
        inner.instances.push(Instance {
            instance: instance.clone(),
            serial: 0,
            entered_surface: None,
            entered_generation: None,
            pending_state: Default::default(),
        });
    }

    fn increment_serial(&self, text_input: &ZwpTextInputV3) {
        if let Some(instance) = self
            .inner
            .lock()
            .unwrap()
            .instances
            .iter_mut()
            .find(|instance| instance.instance == *text_input)
        {
            instance.serial += 1
        }
    }

    /// Return the currently focused surface.
    pub fn focus(&self) -> Option<WlSurface> {
        self.inner.lock().unwrap().focus.clone()
    }

    /// Override the text-input focus affected by ordinary keyboard focus.
    ///
    /// While an override is installed, changing the keyboard focus does not
    /// deactivate the input method or send text-input `leave`/`enter` events.
    /// The override only suppresses the *automatic* keyboard-focus path; an
    /// explicit focus transition still runs.
    ///
    /// This is intended for compositors which route text input to an internal
    /// client while application keyboard focus remains on an ordinary surface.
    pub(crate) fn set_keyboard_focus_override(&self, surface: Option<WlSurface>) {
        let mut inner = self.inner.lock().unwrap();
        inner.keyboard_focus_override = surface.filter(|surface| surface.is_alive());
    }

    /// Whether ordinary keyboard-focus changes currently bypass text input.
    pub(crate) fn keyboard_focus_is_overridden(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let alive = inner
            .keyboard_focus_override
            .as_ref()
            .is_some_and(|surface| surface.is_alive());
        if !alive {
            // A destroyed route target must not suppress keyboard-focus
            // transitions forever.
            inner.keyboard_focus_override = None;
        }
        alive
    }

    /// Advance the focus for the client to `surface`.
    ///
    /// This doesn't send any 'enter' or 'leave' events. A changed focus
    /// nevertheless starts a new focus session: old requests are rejected and
    /// a later `enter` first emits the outstanding `leave` before entering
    /// the new surface.
    pub fn set_focus(&self, surface: Option<WlSurface>) {
        let surface = surface.filter(|surface| surface.is_alive());
        let mut inner = self.inner.lock().unwrap();
        let changed = match (&inner.focus, &surface) {
            (Some(current), Some(next)) => current.id() != next.id(),
            (None, None) => false,
            _ => true,
        };
        if changed {
            inner.focus_generation = inner.focus_generation.wrapping_add(1);
            inner.active_text_input_id = None;
            for instance in &mut inner.instances {
                instance.pending_state = Default::default();
            }
        }
        inner.focus = surface;
    }

    /// Transition text-input focus to `surface` with ordered protocol
    /// notifications.
    ///
    /// The regular keyboard-focus path updates [`Self::set_focus`] and emits
    /// `enter`/`leave` separately. Callers which temporarily route text input
    /// to another client (for example, an internal overlay client) need the
    /// transition to be ordered from the text-input protocol's point of view:
    /// the previous active text input must be cleared, the IME must be
    /// deactivated, and only then may the new surface receive `enter`.
    ///
    /// This is intentionally separate from keyboard focus: the keyboard may
    /// remain on an application surface while text input is temporarily routed
    /// elsewhere.
    pub(crate) fn set_focus_with_enter_leave<D>(
        &self,
        state: &mut D,
        input_method: &InputMethodHandle,
        surface: Option<WlSurface>,
    ) where
        D: SeatHandler + 'static,
    {
        if self
            .transitioning
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            // A compositor callback re-entered the transition. Let the outer
            // transition finish instead of interleaving a second sequence.
            return;
        }
        let _transition = TransitionGuard(self.transitioning.clone());

        let surface = surface.filter(|surface| surface.is_alive());
        let current = self
            .focus()
            .filter(|surface| surface.is_alive());
        let unchanged = match (&current, &surface) {
            (Some(current), Some(surface)) => current.id() == surface.id(),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }

        // Match the keyboard-focus transition: deactivate the IME before the
        // old text-input client is told to leave. `leave` also clears the
        // active text-input object, which is required before another client
        // can issue `enable`.
        if current.is_some() {
            input_method.deactivate_input_method(state);
        }
        self.leave();
        self.set_focus(surface.clone());

        // Smithay only exposes text-input focus to clients while an IME is
        // present. If the IME appears later, its manager sends `enter` to the
        // currently focused text input.
        if surface.is_some() && input_method.has_instance() {
            self.enter();
        }
    }

    /// Send `leave` on every text-input object which received `enter`.
    pub fn leave(&self) {
        let mut inner = self.inner.lock().unwrap();
        // Leaving clears the active text input and any state which was queued
        // by the leaving client. A later focus session must not inherit that
        // pre-leave state.
        inner.active_text_input_id = None;
        for instance in &mut inner.instances {
            if let Some(surface) = instance.entered_surface.take() {
                if surface.is_alive() {
                    instance.instance.leave(&surface);
                }
            }
            instance.entered_generation = None;
            instance.pending_state = Default::default();
        }
    }

    /// Send `enter` on the text-input instances for the currently focused
    /// surface.
    pub fn enter(&self) {
        let mut inner = self.inner.lock().unwrap();
        let Some(focus) = inner.focus.clone().filter(|surface| surface.is_alive()) else {
            return;
        };
        let focus_id = focus.id();
        let generation = inner.focus_generation;

        // `set_focus` is allowed to advance focus without emitting events.
        // If such a transition skipped the ordinary leave path, finish the
        // previous session before entering the new one. This guarantees that
        // `leave` precedes `enter` and that old pending state is discarded.
        let active_id = inner.active_text_input_id.clone();
        let mut stale_active = false;
        for instance in &mut inner.instances {
            let stale = instance.entered_generation != Some(generation)
                || instance
                    .entered_surface
                    .as_ref()
                    .is_none_or(|surface| surface.id() != focus_id);
            if !stale {
                continue;
            }
            if let Some(surface) = instance.entered_surface.take() {
                if surface.is_alive() {
                    instance.instance.leave(&surface);
                }
            }
            instance.entered_generation = None;
            instance.pending_state = Default::default();
            stale_active |= active_id == Some(instance.instance.id());
        }
        if stale_active {
            inner.active_text_input_id = None;
        }

        // The protocol requires `enter` for every text-input object of the
        // focused client. Track each object separately so a newly-created
        // object receives `enter` without duplicating it for existing objects.
        for instance in &mut inner.instances {
            if instance.instance.id().same_client_as(&focus_id)
                && instance.entered_surface.is_none()
            {
                instance.instance.enter(&focus);
                instance.entered_surface = Some(focus.clone());
                instance.entered_generation = Some(generation);
            }
        }
    }

    /// The `discard_state` is used when the input-method signaled that
    /// the state should be discarded and wrong serial sent.
    pub fn done(&self, discard_state: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.with_active_text_input(|text_input, _, serial| {
            if discard_state {
                debug!("discarding text-input state due to serial");
                // Discarding is done by sending non-matching serial.
                text_input.done(0);
            } else {
                text_input.done(serial);
            }
        });
    }

    /// Access the text-input instance for the currently focused surface.
    pub fn with_focused_text_input<F>(&self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface),
    {
        let mut inner = self.inner.lock().unwrap();
        inner.with_focused_client_all_text_inputs(|ti, surface, _| {
            f(ti, surface);
        });
    }

    /// Access the active text-input instance for the currently focused surface.
    pub fn with_active_text_input<F>(&self, mut f: F)
    where
        F: FnMut(&ZwpTextInputV3, &WlSurface),
    {
        let mut inner = self.inner.lock().unwrap();
        inner.with_active_text_input(|ti, surface, _| {
            f(ti, surface);
        });
    }

    /// Call the callback with the serial of the active text_input or with the passed
    /// `default` one when empty.
    pub(crate) fn active_text_input_serial_or_default<F>(&self, default: u32, mut callback: F)
    where
        F: FnMut(u32),
    {
        let mut inner = self.inner.lock().unwrap();
        let mut should_default = true;
        inner.with_active_text_input(|_, _, serial| {
            should_default = false;
            callback(serial);
        });
        if should_default {
            callback(default)
        }
    }
}

/// Releases the focus-transition guard even if a compositor callback panics.
struct TransitionGuard(Arc<AtomicBool>);

impl Drop for TransitionGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// User data of ZwpTextInputV3 object
#[derive(Debug)]
pub struct TextInputUserData {
    pub(super) handle: TextInputHandle,
    pub(crate) input_method_handle: InputMethodHandle,
}

impl<D> Dispatch<ZwpTextInputV3, TextInputUserData, D> for TextInputManagerState
where
    D: Dispatch<ZwpTextInputV3, TextInputUserData>,
    D: SeatHandler,
    D: 'static,
{
    fn request(
        state: &mut D,
        _client: &wayland_server::Client,
        resource: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        data: &TextInputUserData,
        _dhandle: &wayland_server::DisplayHandle,
        _data_init: &mut wayland_server::DataInit<'_, D>,
    ) {
        // Always increment serial to not desync with clients.
        if matches!(request, zwp_text_input_v3::Request::Commit) {
            data.handle.increment_serial(resource);
        }

        // Discard requsets without any active input method instance.
        if !data.input_method_handle.has_instance() {
            debug!("discarding text-input request without IME running");
            return;
        }

        let focus = match data.handle.focus() {
            Some(focus)
                if focus.is_alive() && focus.id().same_client_as(&resource.id()) =>
            {
                focus
            }
            _ => {
                debug!("discarding text-input request for unfocused client");
                return;
            }
        };

        let mut guard = data.handle.inner.lock().unwrap();
        let generation = guard.focus_generation;
        let focus_id = focus.id();
        let pending_state = match guard.instances.iter_mut().find_map(|instance| {
            if instance.instance != *resource {
                return None;
            }
            let entered = instance.entered_generation == Some(generation)
                && instance
                    .entered_surface
                    .as_ref()
                    .is_some_and(|surface| surface.id() == focus_id);
            if !entered {
                return None;
            }
            Some(&mut instance.pending_state)
        }) {
            Some(pending_state) => pending_state,
            None => {
                debug!("discarding text-input request outside the current focus session");
                return;
            }
        };

        match request {
            zwp_text_input_v3::Request::Enable => {
                // `enable` invalidates every state value associated with the
                // previous enable/disable cycle.
                *pending_state = TextInputState {
                    enable: Some(true),
                    ..Default::default()
                };
            }
            zwp_text_input_v3::Request::Disable => {
                pending_state.enable = Some(false);
            }
            zwp_text_input_v3::Request::SetSurroundingText { text, cursor, anchor } => {
                pending_state.surrounding_text = Some((text, cursor as u32, anchor as u32));
            }
            zwp_text_input_v3::Request::SetTextChangeCause { cause } => {
                pending_state.text_change_cause = Some(cause.into_result().unwrap());
            }
            zwp_text_input_v3::Request::SetContentType { hint, purpose } => {
                pending_state.content_type =
                    Some((hint.into_result().unwrap(), purpose.into_result().unwrap()));
            }
            zwp_text_input_v3::Request::SetCursorRectangle { x, y, width, height } => {
                pending_state.cursor_rectangle = Some(Rectangle::new((x, y).into(), (width, height).into()));
            }
            zwp_text_input_v3::Request::Commit => {
                let mut new_state = mem::take(pending_state);
                let _ = pending_state;
                let active_text_input_id = &mut guard.active_text_input_id;

                if active_text_input_id.is_some() && *active_text_input_id != Some(resource.id()) {
                    debug!("discarding text_input request since we already have an active one");
                    return;
                }

                match new_state.enable {
                    Some(true) => {
                        *active_text_input_id = Some(resource.id());
                        // Drop the guard before calling to other subsystem.
                        drop(guard);
                        data.input_method_handle.activate_input_method(state, &focus);
                    }
                    Some(false) => {
                        *active_text_input_id = None;
                        // Drop the guard before calling to other subsystem.
                        drop(guard);
                        data.input_method_handle.deactivate_input_method(state);
                        return;
                    }
                    None => {
                        if *active_text_input_id != Some(resource.id()) {
                            debug!("discarding text_input requests before enabling it");
                            return;
                        }

                        // Drop the guard before calling to other subsystems later on.
                        drop(guard);
                    }
                }

                if let Some((text, cursor, anchor)) = new_state.surrounding_text.take() {
                    data.input_method_handle.with_instance(move |input_method| {
                        input_method.object.surrounding_text(text, cursor, anchor)
                    });
                }

                if let Some(cause) = new_state.text_change_cause.take() {
                    data.input_method_handle.with_instance(move |input_method| {
                        input_method.object.text_change_cause(cause);
                    });
                }

                if let Some((hint, purpose)) = new_state.content_type.take() {
                    data.input_method_handle.with_instance(move |input_method| {
                        input_method.object.content_type(hint, purpose);
                    });
                }

                if let Some(rect) = new_state.cursor_rectangle.take() {
                    data.input_method_handle
                        .set_text_input_rectangle::<D>(state, rect);
                }

                data.input_method_handle.with_instance(|input_method| {
                    input_method.done();
                });
            }
            zwp_text_input_v3::Request::Destroy => {
                // Nothing to do
            }
            _ => unreachable!(),
        }
    }

    fn destroyed(state: &mut D, _client: ClientId, text_input: &ZwpTextInputV3, data: &TextInputUserData) {
        let destroyed_id = text_input.id();
        let deactivate_im = {
            let mut inner = data.handle.inner.lock().unwrap();
            inner.instances.retain(|inst| inst.instance.id() != destroyed_id);

            // Destroying the active object disables the surfaces enabled
            // through it. Clear the stale identity before deactivating the IME
            // so a replacement object can become active immediately.
            if inner.active_text_input_id == Some(destroyed_id) {
                inner.active_text_input_id = None;
                true
            } else {
                false
            }
        };

        if deactivate_im {
            data.input_method_handle.deactivate_input_method(state);
        }
    }
}

#[derive(Debug)]
struct Instance {
    instance: ZwpTextInputV3,
    serial: u32,
    /// Surface for which this object received `enter`.
    entered_surface: Option<WlSurface>,
    /// Focus session in which this object received `enter`.
    entered_generation: Option<u64>,
    pending_state: TextInputState,
}

#[derive(Debug, Default)]
struct TextInputState {
    enable: Option<bool>,
    surrounding_text: Option<(String, u32, u32)>,
    content_type: Option<(ContentHint, ContentPurpose)>,
    cursor_rectangle: Option<Rectangle<i32, Logical>>,
    text_change_cause: Option<ChangeCause>,
}
