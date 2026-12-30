//! Opt-in desktop measurement. Observe the actual EGL window surface, not a
//! companion surface or the reported output refresh rate. No terminal data is logged.
use anyhow::{anyhow, ensure, Result};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;

const MAX_IN_FLIGHT: usize = 64;

fn now_ns() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the initialized timespec is a live output object.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
        return 0;
    }
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

#[derive(Default)]
struct State {
    clock: Option<u32>,
    outstanding: usize,
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    swap: u64,
    frame: u64,
    applied: u64,
    request: u64,
}

pub(super) struct PresentationProbe {
    // The Winit-owned native surface and display outlive this probe.
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    presentation: WpPresentation,
    surface: WlSurface,
    next_swap: u64,
    latest_frame: Option<(u64, u64)>,
    enabled: bool,
}

impl PresentationProbe {
    pub(super) fn opt_in(window: &Window) -> Option<Self> {
        if std::env::var_os("ZELLIJ_EXPERIMENTAL_PRESENTATION").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            return None;
        }
        match Self::for_window(window) {
            Ok(probe) => Some(probe),
            Err(error) => {
                eprintln!("R6_PRESENT_UNAVAILABLE {error:#}");
                None
            },
        }
    }

    fn for_window(window: &Window) -> Result<Self> {
        let RawDisplayHandle::Wayland(display) = window.display_handle()?.as_raw() else {
            return Err(anyhow!("window is not on Wayland"));
        };
        let RawWindowHandle::Wayland(handle) = window.window_handle()?.as_raw() else {
            return Err(anyhow!("window has no Wayland surface"));
        };
        // SAFETY: this is Winit's live display; using a foreign backend does
        // not take ownership. The probe is dropped before the native window.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let presentation: WpPresentation = globals.bind(&queue.handle(), 1..=1, ())?;
        let mut state = State::default();
        queue.roundtrip(&mut state)?;
        ensure!(
            state.clock == Some(libc::CLOCK_MONOTONIC as u32),
            "unsupported presentation clock"
        );
        // SAFETY: the pointer belongs to the same live Wayland window as the display.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }?;
        let surface = WlSurface::from_id(&connection, id)?;
        eprintln!("R6_PRESENT_READY clock=monotonic");
        Ok(Self {
            connection,
            queue,
            state,
            presentation,
            surface,
            next_swap: 0,
            latest_frame: None,
            enabled: true,
        })
    }

    pub(super) fn note_frame(&mut self, seq: u64) {
        if !self.enabled {
            return;
        }
        let at = now_ns();
        self.latest_frame = Some((seq, at));
        eprintln!("R6_FRAME seq={seq} at={at}");
    }

    pub(super) fn pump(&mut self) {
        if self.enabled && self.queue.dispatch_pending(&mut self.state).is_err() {
            self.enabled = false;
            eprintln!("R6_PRESENT_UNAVAILABLE feedback dispatch failed");
        }
    }

    // Request just before eglSwapBuffers commits this actual window surface.
    // No extra round trip or periodic timer in the drawing/idle path.
    pub(super) fn before_swap(&mut self) {
        self.pump();
        if !self.enabled {
            return;
        }
        self.next_swap += 1;
        let (frame, applied) = self.latest_frame.take().unwrap_or((0, 0));
        let sample = Sample {
            swap: self.next_swap,
            frame,
            applied,
            request: now_ns(),
        };
        if self.state.outstanding >= MAX_IN_FLIGHT {
            eprintln!("R6_PRESENT_SKIPPED swap={}", sample.swap);
            return;
        }
        let _feedback = self
            .presentation
            .feedback(&self.surface, &self.queue.handle(), sample);
        self.state.outstanding += 1;
        eprintln!(
            "R6_SWAP swap={} frame={} applied={} request={}",
            sample.swap, frame, applied, sample.request
        );
    }
}

impl Drop for PresentationProbe {
    fn drop(&mut self) {
        self.pump();
        self.presentation.destroy();
        let _ = self.connection.flush();
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpPresentation, ()> for State {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.clock = Some(clk_id);
        }
    }
}

impl Dispatch<WpPresentationFeedback, Sample> for State {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        s: &Sample,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                seq_hi,
                seq_lo,
                ..
            } => {
                state.outstanding = state.outstanding.saturating_sub(1);
                let at = ((u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo)) * 1_000_000_000
                    + u64::from(tv_nsec);
                let vblank = (u64::from(seq_hi) << 32) | u64::from(seq_lo);
                eprintln!(
                    "R6_PRESENT swap={} frame={} applied={} request={} at={} refresh={} vblank={}",
                    s.swap, s.frame, s.applied, s.request, at, refresh, vblank
                );
            },
            wp_presentation_feedback::Event::Discarded => {
                state.outstanding = state.outstanding.saturating_sub(1);
                eprintln!(
                    "R6_DISCARDED swap={} frame={} request={}",
                    s.swap, s.frame, s.request
                );
            },
            _ => {},
        }
    }
}
