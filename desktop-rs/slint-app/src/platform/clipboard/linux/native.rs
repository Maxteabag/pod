//! On a compositor without data control the focused client's connection
//! can still read the selection. Bind the globals once on the reader thread.
//! Request an offer only while pasting, never monitor clipboard changes.

use std::cell::RefCell;
use std::io;
use std::os::fd::AsFd;
use std::sync::mpsc;
use std::time::Instant;

use slint::winit_030::{invoke_from_active_event_loop, winit};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer::{self, WlDataOffer},
    wl_registry::WlRegistry,
    wl_seat::WlSeat,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1 as PrimaryManager,
    zwp_primary_selection_device_v1::{self as primary_device, ZwpPrimarySelectionDeviceV1 as PrimaryDevice},
    zwp_primary_selection_offer_v1::{self as primary_offer, ZwpPrimarySelectionOfferV1 as PrimaryOffer},
};
use winit::event_loop::OwnedDisplayHandle;
use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

use super::{Contents, MimeType, decode, paste, transfer};

enum Device {
    Regular(WlDataDevice),
    Primary(PrimaryDevice),
}

impl Drop for Device {
    fn drop(&mut self) {
        match self {
            Self::Regular(device) => device.release(),
            Self::Primary(device) => device.destroy(),
        }
    }
}

struct Reader {
    queue: EventQueue<Selection>,
    seat: WlSeat,
    manager: WlDataDeviceManager,
    primary_manager: Option<PrimaryManager>,
    // Last to drop, after the guest queue and all its proxies.
    _display: OwnedDisplayHandle,
}

impl Reader {
    fn new(deadline: Instant) -> Option<Self> {
        let (send, receive) = mpsc::channel();
        invoke_from_active_event_loop(move |event_loop| {
            let _ = send.send(event_loop.owned_display_handle());
        })
        .ok()?;
        let display = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()?;
        let RawDisplayHandle::Wayland(handle) = display.display_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the owned winit display keeps the connection live. Only
        // proxies created here are dispatched on this private queue.
        let backend = unsafe { wayland_client::backend::Backend::from_foreign_display(handle.display.as_ptr().cast()) };
        let (globals, queue) = registry_queue_init(&Connection::from_backend(backend)).ok()?;
        let manager = globals.bind(&queue.handle(), 2..=3, ()).ok()?;
        let seat = globals.bind(&queue.handle(), 1..=5, ()).ok()?;
        let primary_manager = globals.bind(&queue.handle(), 1..=1, ()).ok();
        globals.destroy();
        Some(Self {
            queue,
            seat,
            manager,
            primary_manager,
            _display: display,
        })
    }

    fn read(&mut self, mime: MimeType<'_>, primary: bool, deadline: Instant) -> io::Result<Contents> {
        let handle = self.queue.handle();
        let device = if primary {
            let Some(manager) = &self.primary_manager else {
                return Ok(Contents::Empty);
            };
            Device::Primary(manager.get_device(&self.seat, &handle, ()))
        } else {
            Device::Regular(self.manager.get_data_device(&self.seat, &handle, ()))
        };
        let mut selection = Selection::default();
        let transfer_request = self
            .queue
            .roundtrip(&mut selection)
            .map_err(io::Error::other)
            .and_then(|_| selection.receive(mime));
        drop(selection);
        drop(device);
        self.queue.flush().map_err(io::Error::other)?;
        let Some((pipe, kind)) = transfer_request? else {
            return Ok(Contents::Empty);
        };
        Ok(decode(&kind, transfer(pipe, deadline)?))
    }
}

pub(super) fn read(mime: MimeType<'_>, primary: bool, deadline: Instant) -> Option<io::Result<Contents>> {
    thread_local! { static READER: RefCell<Option<Reader>> = const { RefCell::new(None) }; }
    READER.with_borrow_mut(|reader| {
        if reader.is_none() {
            *reader = Reader::new(deadline);
        }
        Some(reader.as_mut()?.read(mime, primary, deadline))
    })
}

enum Offer {
    Regular(WlDataOffer),
    Primary(PrimaryOffer),
}

impl Offer {
    fn id(&self) -> wayland_client::backend::ObjectId {
        match self {
            Self::Regular(offer) => offer.id(),
            Self::Primary(offer) => offer.id(),
        }
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        match self {
            Self::Regular(offer) => offer.destroy(),
            Self::Primary(offer) => offer.destroy(),
        }
    }
}

#[derive(Default)]
struct Selection {
    offers: Vec<(Offer, Vec<String>)>,
    current: Option<wayland_client::backend::ObjectId>,
}

impl Selection {
    fn offered(&mut self, offer: &impl Proxy, mime_type: String) {
        if let Some((_, types)) = self.offers.iter_mut().find(|(o, _)| o.id() == offer.id()) {
            types.push(mime_type);
        }
    }

    fn receive(&mut self, mime: MimeType<'_>) -> io::Result<Option<(io::PipeReader, String)>> {
        let Some((offer, types)) = self
            .offers
            .iter_mut()
            .find(|(offer, _)| Some(offer.id()) == self.current)
        else {
            return Ok(None);
        };
        let Some(kind) = paste::select_mime_type(std::mem::take(types), mime) else {
            return Ok(None);
        };
        let (pipe, writer) = io::pipe()?;
        match offer {
            Offer::Regular(offer) => offer.receive(kind.clone(), writer.as_fd()),
            Offer::Primary(offer) => offer.receive(kind.clone(), writer.as_fd()),
        }
        Ok(Some((pipe, kind)))
    }
}

delegate_noop!(Selection: ignore WlSeat);
delegate_noop!(Selection: WlDataDeviceManager);
delegate_noop!(Selection: PrimaryManager);

impl Dispatch<WlRegistry, GlobalListContents> for Selection {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataDevice, ()> for Selection {
    event_created_child!(Selection, WlDataDevice, [wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ())]);

    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => state.offers.push((Offer::Regular(id), Vec::new())),
            wl_data_device::Event::Selection { id } => state.current = id.map(|o| o.id()),
            _ => (),
        }
    }
}

impl Dispatch<WlDataOffer, ()> for Selection {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state.offered(offer, mime_type);
        }
    }
}

impl Dispatch<PrimaryDevice, ()> for Selection {
    event_created_child!(Selection, PrimaryDevice, [primary_device::EVT_DATA_OFFER_OPCODE => (PrimaryOffer, ())]);

    fn event(
        state: &mut Self,
        _: &PrimaryDevice,
        event: primary_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            primary_device::Event::DataOffer { offer } => state.offers.push((Offer::Primary(offer), Vec::new())),
            primary_device::Event::Selection { id } => state.current = id.map(|o| o.id()),
            _ => (),
        }
    }
}

impl Dispatch<PrimaryOffer, ()> for Selection {
    fn event(
        state: &mut Self,
        offer: &PrimaryOffer,
        event: primary_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let primary_offer::Event::Offer { mime_type } = event {
            state.offered(offer, mime_type);
        }
    }
}
