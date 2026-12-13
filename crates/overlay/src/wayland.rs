//! Wayland connection: zwlr_layer_shell_v1 overlay surface, click-through input
//! region (implicit: no input region means clicks pass through layer-shell
//! overlay surfaces on KWin), wl_shm buffer commit. Re-maps/unmaps the surface
//! on demand so KWin can resume direct scanout when the HUD is hidden.

use libc;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Condvar, Mutex};

use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_compositor::{self, WlCompositor},
    wl_region::{self, WlRegion},
    wl_shm::{self, WlShm},
    wl_shm_pool::{self, WlShmPool},
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};
use wl_buffer::Event as WlBufferEvent;
use wl_compositor::Event as WlCompositorEvent;
use wl_shm::Event as WlShmEvent;
use wl_shm_pool::Event as WlShmPoolEvent;
use zwlr_layer_surface_v1::Event as ZwlrLayerSurfaceV1Event;

pub struct WaylandState {
    connection: Connection,
    /// Held in an Option so we can temporarily take it out while dispatching
    /// (the queue needs `&mut self` as its dispatch state).
    event_queue: Option<EventQueue<WaylandState>>,
    compositor: WlCompositor,
    shm: WlShm,
    layer_shell: ZwlrLayerShellV1,
    pub surface: Option<(WlSurface, ZwlrLayerSurfaceV1)>,
    pub configured: Arc<(Mutex<bool>, Condvar)>,
    pub surface_size: (u32, u32),
    /// Size we last asked the compositor for via set_size.
    requested_size: Option<(u32, u32)>,
    current_anchor: Option<Anchor>,
    current_margins: Option<(i32, i32, i32, i32)>,
    // SHM double-buffer bookkeeping (ping-pong between slot 0 and slot 1)
    shm_file: Option<OwnedFd>,
    shm_slot_size: usize,
    pool: Option<WlShmPool>,
    buffers: [Option<WlBuffer>; 2],
    next_slot: usize,
}

impl WaylandState {
    pub fn connect() -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let (globals, event_queue) = globals::registry(&conn).ok()?;
        // wl_surface v4+ is required for damage_buffer()
        let compositor = globals.bind(&event_queue.handle(), 1..=6, ()).ok()?;
        let shm = globals.bind(&event_queue.handle(), 1..=1, ()).ok()?;
        let layer_shell = globals.bind(&event_queue.handle(), 1..=1, ()).ok()?;
        Some(WaylandState {
            connection: conn,
            event_queue: Some(event_queue),
            compositor,
            shm,
            layer_shell,
            surface: None,
            configured: Arc::new((Mutex::new(false), Condvar::new())),
            surface_size: (0, 0),
            requested_size: None,
            current_anchor: None,
            current_margins: None,
            shm_file: None,
            shm_slot_size: 0,
            pool: None,
            buffers: [None, None],
            next_slot: 0,
        })
    }

    fn queue(&mut self) -> &mut EventQueue<Self> {
        self.event_queue.as_mut().expect("event queue taken")
    }

    /// Dispatch all currently-queued events without blocking.
    pub fn dispatch_pending(&mut self) {
        if let Some(mut q) = self.event_queue.take() {
            if let Err(e) = self.connection.flush() {
                eprintln!("huxell: flush error: {e}");
            }
            if let Err(e) = q.dispatch_pending(self) {
                eprintln!("huxell: dispatch error: {e}");
            }
            if let Err(e) = q.flush() {
                eprintln!("huxell: queue flush error: {e}");
            }
            self.event_queue = Some(q);
        }
    }

    /// Block until at least one event has been dispatched (or timeout).
    fn blocking_dispatch_timeout(&mut self, timeout: std::time::Duration) -> bool {
        if let Some(mut q) = self.event_queue.take() {
            let result = q.blocking_dispatch(self);
            self.event_queue = Some(q);
            let _ = timeout;
            result.is_ok()
        } else {
            false
        }
    }

    /// Create (or recreate) the layer surface and wait for the first configure.
    /// `margins` is `(top, right, bottom, left)`.
    pub fn create_surface(&mut self, anchor: Anchor, margins: (i32, i32, i32, i32)) {
        self.destroy_surface();
        let qh = self
            .event_queue
            .as_ref()
            .expect("event queue taken")
            .handle();
        let surface = self.compositor.create_surface(&qh, ());
        // Empty input region makes the overlay 100% click-through on Wayland/KWin.
        let empty_region = self.compositor.create_region(&qh, ());
        surface.set_input_region(Some(&empty_region));
        empty_region.destroy();

        let lsurface = self.layer_shell.get_layer_surface(
            &surface,
            None, // default output
            Layer::Overlay,
            "huxell".to_string(),
            &qh,
            (),
        );
        lsurface.set_anchor(anchor);
        lsurface.set_exclusive_zone(-1);
        lsurface.set_keyboard_interactivity(KeyboardInteractivity::None);
        lsurface.set_margin(margins.0, margins.1, margins.2, margins.3);
        lsurface.set_size(1, 1); // placeholder; real size set before each frame commit
        surface.commit();

        self.surface = Some((surface, lsurface));
        self.surface_size = (0, 0);
        self.requested_size = None;
        self.current_anchor = Some(anchor);
        self.current_margins = Some(margins);

        // Wait for and ack the initial configure. Without an ack, committing a
        // buffer is a protocol error and KWin will ignore/drop the surface.
        {
            let (lock, cvar) = &*self.configured;
            *lock.lock().unwrap() = false;
            let _ = cvar;
        }
        for _ in 0..50 {
            self.dispatch_pending();
            let done = {
                let (lock, _) = &*self.configured;
                *lock.lock().unwrap()
            };
            if done {
                return;
            }
            self.blocking_dispatch_timeout(std::time::Duration::from_millis(50));
        }
        eprintln!("huxell: layer surface configure timeout");
    }

    pub fn destroy_surface(&mut self) {
        if let Some((surface, lsurface)) = self.surface.take() {
            for b in &mut self.buffers {
                if let Some(old) = b.take() {
                    old.destroy();
                }
            }
            if let Some(p) = self.pool.take() {
                p.destroy();
            }
            self.shm_slot_size = 0;
            self.shm_file = None;
            lsurface.destroy();
            surface.destroy();
            self.connection.flush().ok();
        }
    }

    pub fn ensure_surface(&mut self, anchor: Anchor, margins: (i32, i32, i32, i32)) {
        if self.surface.is_none() {
            self.create_surface(anchor, margins);
        }
    }

    pub fn hide(&mut self) {
        self.destroy_surface();
    }

    /// Attach a premultiplied RGBA pixmap (converted to BGRA for wl_shm Argb8888) and commit.
    pub fn present(
        &mut self,
        pixmap: &tiny_skia::Pixmap,
        anchor: Anchor,
        margins: (i32, i32, i32, i32),
    ) -> bool {
        if self.surface.is_none() {
            self.create_surface(anchor, margins);
        }
        let (w, h) = (pixmap.width(), pixmap.height());

        // Apply live anchor/margin changes without recreating the surface.
        let mut layout_changed = false;
        if self.current_anchor != Some(anchor) {
            if let Some((_, lsurface)) = self.surface.as_ref() {
                lsurface.set_anchor(anchor);
                self.current_anchor = Some(anchor);
                layout_changed = true;
            }
        }
        if self.current_margins != Some(margins) {
            if let Some((_, lsurface)) = self.surface.as_ref() {
                lsurface.set_margin(margins.0, margins.1, margins.2, margins.3);
                self.current_margins = Some(margins);
                layout_changed = true;
            }
        }

        // Apply live anchor/margin/size changes cleanly via a single roundtrip so
        // KWin never stretches the old buffer or blocks waiting for events.
        if self.requested_size != Some((w, h)) || layout_changed {
            if let Some((surface, lsurface)) = self.surface.as_ref() {
                lsurface.set_size(w, h);
                surface.commit();
            }
            self.requested_size = Some((w, h));
            self.roundtrip();
        }

        let stride = (w * 4) as i32;
        let frame_bytes = (stride * h as i32) as usize;

        // Grow double-buffered shm pool with 1.5x headroom so small resizes never reallocate.
        if self.shm_slot_size < frame_bytes || self.pool.is_none() {
            for b in &mut self.buffers {
                if let Some(old) = b.take() {
                    old.destroy();
                }
            }
            if let Some(p) = self.pool.take() {
                p.destroy();
            }
            let slot_bytes = (frame_bytes + frame_bytes / 2).max(4096);
            let total_bytes = slot_bytes * 2;
            let fd = create_shm_fd(total_bytes as i64);
            ftruncate(fd.as_raw_fd(), total_bytes as i64);
            let qh = self
                .event_queue
                .as_ref()
                .expect("event queue taken")
                .handle();
            let pool = self.shm.create_pool(
                unsafe { BorrowedFd::borrow_raw(fd.as_raw_fd()) },
                total_bytes as i32,
                &qh,
                (),
            );
            self.pool = Some(pool);
            self.shm_file = Some(fd);
            self.shm_slot_size = slot_bytes;
            self.next_slot = 0;
        }

        let slot = self.next_slot;
        self.next_slot ^= 1;
        let offset = slot * self.shm_slot_size;

        // Destroy the old buffer in this slot (from 2 frames ago) before reusing its memory.
        if let Some(old) = self.buffers[slot].take() {
            old.destroy();
        }

        let pool = match &self.pool {
            Some(p) => p,
            None => return false,
        };
        let qh = self
            .event_queue
            .as_ref()
            .expect("event queue taken")
            .handle();
        let buffer = pool.create_buffer(
            offset as i32,
            w as i32,
            h as i32,
            stride,
            wl_shm::Format::Argb8888,
            &qh,
            (),
        );

        // Copy pixels into the chosen double-buffer slot (RGBA -> BGRA for Wayland Argb8888).
        let fd = match &self.shm_file {
            Some(f) => f,
            None => return false,
        };
        let total_bytes = self.shm_slot_size * 2;
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                total_bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return false;
        }
        unsafe {
            let src = pixmap.data();
            let dst_ptr = (base as *mut u8).add(offset);
            let out = std::slice::from_raw_parts_mut(dst_ptr, frame_bytes);
            for (s, d) in src.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
                d[0] = s[2]; // B
                d[1] = s[1]; // G
                d[2] = s[0]; // R
                d[3] = s[3]; // A
            }
            libc::munmap(base, total_bytes);
        }

        let (surface, _lsurface) = match &self.surface {
            Some(s) => s,
            None => return false,
        };
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, w as i32, h as i32);
        surface.commit();
        self.connection.flush().ok();

        self.buffers[slot] = Some(buffer);
        true
    }

    /// Pump the queue once per frame: flush outgoing requests, then roundtrip
    /// so incoming events (incl. wl_display errors) are actually read.
    pub fn pump(&mut self) {
        if let Some(mut q) = self.event_queue.take() {
            if let Err(e) = self.connection.flush() {
                eprintln!("huxell: wayland flush error: {e}");
            }
            if let Err(e) = q.roundtrip(self) {
                eprintln!("huxell: wayland roundtrip error: {e:?}");
            }
            self.event_queue = Some(q);
        }
    }

    pub fn roundtrip(&mut self) {
        // Drop the queue first to satisfy the borrow checker.
        if let Some(mut q) = self.event_queue.take() {
            q.roundtrip(self).ok();
            self.event_queue = Some(q);
        }
    }
}

impl Dispatch<WlSurface, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _surface: &WlSurface,
        _event: wayland_client::protocol::wl_surface::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        lsurface: &ZwlrLayerSurfaceV1,
        event: ZwlrLayerSurfaceV1Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ZwlrLayerSurfaceV1Event::Configure {
                serial, width, height, ..
            } => {
                state.surface_size = (width, height);
                let (lock, cvar) = &*state.configured;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
                lsurface.ack_configure(serial);
            }
            ZwlrLayerSurfaceV1Event::Closed => {
                state.surface = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlShmPool, ()> for WaylandState {
    fn event(_s: &mut Self, _: &WlShmPool, _: WlShmPoolEvent, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlBuffer, ()> for WaylandState {
    fn event(_s: &mut Self, _: &WlBuffer, _: WlBufferEvent, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlShm, ()> for WaylandState {
    fn event(_s: &mut Self, _: &WlShm, _: WlShmEvent, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlCompositor, ()> for WaylandState {
    fn event(_s: &mut Self, _: &WlCompositor, _: WlCompositorEvent, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlRegion, ()> for WaylandState {
    fn event(_s: &mut Self, _: &WlRegion, _: wl_region::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wayland_client::protocol::wl_registry::WlRegistry, ()> for WaylandState {
    fn event(_s: &mut Self, _: &wayland_client::protocol::wl_registry::WlRegistry,
             _: wayland_client::protocol::wl_registry::Event,
             _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wayland_client::protocol::wl_output::WlOutput, ()> for WaylandState {
    fn event(_s: &mut Self, _: &wayland_client::protocol::wl_output::WlOutput,
             _: wayland_client::protocol::wl_output::Event,
             _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wayland_client::protocol::wl_callback::WlCallback, ()> for WaylandState {
    fn event(_s: &mut Self, _: &wayland_client::protocol::wl_callback::WlCallback,
             _: wayland_client::protocol::wl_callback::Event,
             _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrLayerShellV1, ()> for WaylandState {
    fn event(_s: &mut Self, _: &ZwlrLayerShellV1,
             _: wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Event,
             _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

mod globals {
    use super::*;

    /// Minimal state for the initial registry roundtrip only.
    pub struct RegistryInit;

    impl Dispatch<wayland_client::protocol::wl_registry::WlRegistry, wayland_client::globals::GlobalListContents> for RegistryInit {
        fn event(
            _s: &mut Self,
            _registry: &wayland_client::protocol::wl_registry::WlRegistry,
            _event: wayland_client::protocol::wl_registry::Event,
            _data: &wayland_client::globals::GlobalListContents,
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    pub fn registry(conn: &Connection) -> std::io::Result<(
        wayland_client::globals::GlobalList,
        EventQueue<WaylandState>,
    )> {
        let (globals, _) = wayland_client::globals::registry_queue_init::<RegistryInit>(conn)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let event_queue = conn.new_event_queue::<WaylandState>();
        Ok((globals, event_queue))
    }
}

fn create_shm_fd(size: i64) -> OwnedFd {
    let name = b"huxell-shm\0";
    let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
    let fd = unsafe { libc::syscall(libc::SYS_memfd_create, name.as_ptr(), flags) as i32 };
    if fd >= 0 {
        unsafe { libc::ftruncate(fd, size) };
        return unsafe { OwnedFd::from_raw_fd(fd) };
    }
    let path = b"/huxell-shm\0";
    let fd = unsafe {
        libc::shm_open(path.as_ptr() as *const _, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL, 0o600)
    };
    unsafe { libc::shm_unlink(path.as_ptr() as *const _) };
    unsafe { libc::ftruncate(fd, size) };
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn ftruncate(fd: libc::c_int, size: i64) {
    unsafe { libc::ftruncate(fd, size) };
}
