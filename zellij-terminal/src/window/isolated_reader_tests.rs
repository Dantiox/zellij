//! Opt-in graphical fixture for R6. No production session or local recording is opened.
//! The broker retains the immutable request; helper output is never a routing command.
use super::{terminal_app, App, TerminalWindow, Verdict, Wake, WindowOptions, WindowWake};
use crate::config::{options, settings::Settings, window_state::Startup};
use crate::input::{clipboard::Clipboard, keyboard};
use crate::session::{
    client_loop::{Ending, LoopOptions},
    connection::{
        Connection, Detacher, Geometry, GeometryHandle, MessageSink, MessageSource, Role,
    },
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::io;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, ModifiersState},
    window::WindowId,
};
use zellij_utils::{
    data::{BareKey, KeyWithModifier},
    ipc::{isolated_reader::IsolatedReader, ClientToServerMsg, IpcReceiveError, ServerToClientMsg},
    structured_render::{FrameBuilder, WireCell},
};

const MAX_FRAME: usize = zellij_utils::ipc::isolated_reader::MAX_RENDER;
use crate::session::reader_broker::{Broker, MAX_BODY, WAIT};

// A fixture submits one complete packet at a time. The shared candidate owns
// the real length-prefixed routing/validation policy; the fixture additionally
// rejects a packet with any bytes left over (rather than a continuous stream).
fn read_request(
    wire: &[u8],
    validate: impl FnOnce(&[u8]) -> std::result::Result<u32, IpcReceiveError>,
) -> Result<Vec<u8>> {
    let prefix = wire.get(..4).context("missing length")?;
    ensure!(
        wire.len() - 4 <= MAX_BODY
            && u32::from_le_bytes(prefix.try_into()?) as usize == wire.len() - 4,
        "invalid request size"
    );
    let mut reader = IsolatedReader::new(io::Cursor::new(wire));
    match reader.receive(validate).map_err(|e| anyhow!("{e}"))? {
        ServerToClientMsg::RenderFrame { frame } => Ok(frame),
        _ => bail!("expected a render frame"),
    }
}

fn checked_frame(wire: &[u8], reply: u32) -> Result<Vec<u8>> {
    read_request(wire, |_| Ok(reply))
}

fn push_varint(mut n: usize, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push((n as u8 & 0x7f) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn packet(frame: &[u8]) -> Vec<u8> {
    let mut inner = vec![0x0a];
    push_varint(frame.len(), &mut inner);
    inner.extend_from_slice(frame);
    let mut body = Vec::new();
    push_varint(20 << 3 | 2, &mut body);
    push_varint(inner.len(), &mut body);
    body.extend_from_slice(&inner);
    let mut wire = (body.len() as u32).to_le_bytes().to_vec();
    wire.extend_from_slice(&body);
    wire
}

fn fixture(geometry: Geometry, seq: u64, ch: char) -> Vec<u8> {
    let mut frame = FrameBuilder::new(geometry.cols as u16, geometry.rows as u16, seq);
    frame.set_full_repaint(true);
    frame.push_row(
        0,
        0,
        &[WireCell {
            ch: ch.into(),
            ..WireCell::BLANK
        }],
    );
    frame.finish()
}

#[test]
fn parent_checks_the_exact_envelope_and_reply() -> Result<()> {
    let frame = fixture(
        Geometry {
            rows: 4,
            cols: 8,
            cell_width: 10,
            cell_height: 20,
        },
        1,
        'a',
    );
    let wire = packet(&frame);
    let len = frame.len() as u32;
    assert_eq!(checked_frame(&wire, len)?, frame);
    assert!(checked_frame(&wire, len - 1).is_err());
    assert!(checked_frame(&wire, 0).is_err());
    assert!(checked_frame(&wire, MAX_FRAME as u32 + 1).is_err());
    assert!(checked_frame(&wire[..wire.len() - 1], len).is_err());
    let mut trailing = wire.clone();
    trailing.extend_from_slice(&[0x08, 0x00]);
    let size = (trailing.len() - 4) as u32;
    trailing[..4].copy_from_slice(&size.to_le_bytes());
    assert!(checked_frame(&trailing, len).is_err());
    let mut noncanonical = wire.clone();
    noncanonical.splice(4..6, [0xa2, 0x81, 0x00]);
    let size = (noncanonical.len() - 4) as u32;
    noncanonical[..4].copy_from_slice(&size.to_le_bytes());
    assert!(checked_frame(&noncanonical, len).is_err());
    assert!(checked_frame(&packet(&[0; 8]), 8).is_err());
    Ok(())
}

impl Broker {
    fn forward(&mut self, wire: &[u8]) -> Result<Vec<u8>> {
        let mut failure = None;
        let result = read_request(wire, |body| match self.exchange(body) {
            Ok(reply) => Ok(reply),
            Err(error) => {
                failure = Some(error);
                Err(IpcReceiveError::Disconnected)
            },
        });
        failure.map_or(result, Err)
    }
}

fn helper_path() -> Result<std::path::PathBuf> {
    Ok(std::env::var_os("ZELLIJ_READER_LAB")
        .context("set ZELLIJ_READER_LAB to the absolute path of the built example")?
        .into())
}

#[test]
#[ignore = "requires a built reader_lab executable; no display needed"]
fn broker_bounds_io_and_reaps_only_its_own_helper() -> Result<()> {
    let lab = helper_path()?;
    let geometry = Geometry {
        rows: 4,
        cols: 8,
        cell_width: 10,
        cell_height: 20,
    };
    let frame = fixture(geometry, 1, 'a');
    let wire = packet(&frame);
    let mut healthy = Broker::launch(&lab)?;
    let mut paused = Broker::launch(&lab)?;
    assert_eq!(healthy.forward(&wire)?, frame);
    let mut large_builder = FrameBuilder::new(320, 100, 2);
    large_builder.set_full_repaint(true);
    let row = [WireCell {
        ch: u32::from('x'),
        ..WireCell::BLANK
    }; 320];
    for y in 0..100 {
        large_builder.push_row(y, 0, &row);
    }
    let large = large_builder.finish();
    assert!(large.len() > 256 * 1024 && large.len() < MAX_FRAME);
    assert_eq!(healthy.forward(&packet(&large))?, large);
    assert_eq!(paused.forward(&wire)?, frame);
    // Stop only this disposable helper; the broker must return by its deadline.
    // SAFETY: the PID is from the live child we own and have not reaped.
    ensure!(
        unsafe { libc::kill(paused.child.id() as i32, libc::SIGSTOP) } == 0,
        "could not pause fixture helper"
    );
    let start = Instant::now();
    assert!(paused.forward(&wire).is_err());
    ensure!(
        start.elapsed() >= WAIT,
        "paused helper did not reach deadline"
    );
    drop(paused);
    let next = fixture(geometry, 2, 'b');
    assert_eq!(healthy.forward(&packet(&next))?, next);
    Ok(())
}

#[derive(Debug)]
enum Job {
    Frame(Vec<u8>),
    Crash(Vec<u8>),
}

// The broker is on an unrestricted coordinator thread. The actual graphical
// reader retains its existing thread-local filter and only consumes typed messages.
struct Source(mpsc::Receiver<ServerToClientMsg>);
impl MessageSource for Source {
    fn recv_msg(&mut self) -> std::result::Result<ServerToClientMsg, IpcReceiveError> {
        self.0.recv().map_err(|_| IpcReceiveError::Disconnected)
    }
}

#[derive(Default)]
struct Sink(Mutex<Vec<ClientToServerMsg>>);
impl MessageSink for Sink {
    fn send_msg(&self, msg: ClientToServerMsg) -> Result<()> {
        self.0.lock().unwrap().push(msg);
        Ok(())
    }
}

// Same client loop and terminal state, without a display server. This test
// remains useful on a host that cannot create native windows.
#[test]
#[ignore = "requires a built reader_lab executable; no display needed"]
fn isolated_frames_reach_terminal_state_and_dispatch_input() -> Result<()> {
    use crate::session::client_loop::{run_with_sink, RenderSink};
    use zellij_utils::ipc::ExitReason;

    struct AppSink<'a>(&'a mut App);
    impl RenderSink for AppSink<'_> {
        fn frame(&mut self, frame: Vec<u8>) -> bool {
            self.0.on_wake(WindowWake::Frame(frame)) == Verdict::Keep
        }
        fn finished(&mut self, _: Ending) -> bool {
            true
        }
        fn acknowledges_frames(&self) -> bool {
            true
        }
    }

    let mut broker = Broker::launch(&helper_path()?)?;
    let geometry = Geometry {
        rows: 4,
        cols: 8,
        cell_width: 10,
        cell_height: 20,
    };
    let (messages, source) = mpsc::channel();
    for (seq, ch) in [(1, 'a'), (2, 'b')] {
        let wire = packet(&fixture(geometry, seq, ch));
        messages.send(ServerToClientMsg::RenderFrame {
            frame: broker.forward(&wire)?,
        })?;
    }
    messages.send(ServerToClientMsg::Exit {
        exit_reason: ExitReason::NormalDetached,
    })?;
    drop(messages);
    let sent = Arc::new(Sink::default());
    let connection = Connection {
        sender: sent.clone(),
        receiver: Box::new(Source(source)),
        session_name: "isolated-headless-fixture".into(),
        geometry: GeometryHandle::new(geometry),
        role: Role::Participant,
        remote: false,
    };
    let settings = Settings::default();
    let mut options = options::resolve(&settings, None);
    options.font.system_fonts = false;
    let fonts = options.font.stack(1.0)?;
    let mut app = super::run::Rendering::bring_up(
        &options,
        fonts,
        Startup::windowed(geometry.rows, geometry.cols),
    )
    .into_app(
        Some(sent.clone()),
        Role::Participant,
        connection.geometry.clone(),
        "isolated-headless-fixture".into(),
        settings,
        Arc::new(Mutex::new(Clipboard::in_memory())),
        None,
    );
    let outcome = run_with_sink(connection, LoopOptions::default(), &mut AppSink(&mut app))?;
    assert_eq!(outcome.render_count, 2);
    assert_eq!(outcome.exit_reason, Some(ExitReason::NormalDetached));
    assert_eq!(app.state.screen().cell(0, 0).ch, u32::from('b'));
    app.press(keyboard::Press::new(
        Key::Character("q".into()),
        ModifiersState::empty(),
    ));
    let sent = sent.0.lock().unwrap();
    let acks: Vec<_> = sent
        .iter()
        .filter_map(|msg| match msg {
            ClientToServerMsg::RenderFrameAck { seq } => Some(*seq),
            _ => None,
        })
        .collect();
    assert_eq!(acks, [1, 2]);
    assert!(sent.iter().any(|msg| {
        matches!(msg, ClientToServerMsg::Key { key, .. }
            if *key == KeyWithModifier::new(BareKey::Char('q')))
    }));
    Ok(())
}

struct FixtureWindow {
    app: Option<App>,
    jobs: Option<mpsc::SyncSender<Job>>,
    worker: Option<JoinHandle<Result<()>>>,
    sent: Arc<Sink>,
    expected: char,
    sequence: u64,
    drawn: bool,
    swaps_before_frame: u64,
    lost: bool,
}

impl FixtureWindow {
    fn start(key: u64, lab: &Path, event_loop: &EventLoop<Wake>) -> Result<Self> {
        let mut broker = Broker::launch(lab)?;
        let (jobs, requests) = mpsc::sync_channel(1);
        let (messages, source) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            while let Ok(job) = requests.recv() {
                let (wire, crash) = match job {
                    Job::Frame(wire) => (wire, false),
                    Job::Crash(wire) => (wire, true),
                };
                if crash {
                    broker.child.kill()?;
                    broker.child.wait()?;
                }
                let result = broker.forward(&wire);
                if crash {
                    ensure!(result.is_err(), "a dead helper delivered a frame");
                    return Ok(());
                }
                messages.send(ServerToClientMsg::RenderFrame { frame: result? })?;
            }
            Ok(())
        });
        let sent = Arc::new(Sink::default());
        let geometry = Geometry {
            rows: 12,
            cols: 40,
            cell_width: 10,
            cell_height: 20,
        };
        let connection = Connection {
            sender: sent.clone(),
            receiver: Box::new(Source(source)),
            session_name: format!("isolated-reader-fixture-{key}"),
            geometry: GeometryHandle::new(geometry),
            role: Role::Participant,
            remote: false,
        };
        let settings = Settings::default();
        let mut options = options::resolve(&settings, None);
        options.font.system_fonts = false;
        let fonts = options.font.stack(1.0)?;
        let app = terminal_app(
            TerminalWindow {
                window: WindowOptions {
                    options,
                    settings,
                    detacher: Detacher::new(sent.clone(), Role::Participant),
                    startup: Startup::windowed(geometry.rows, geometry.cols),
                    title: Some(format!("Reader fixture {key}")),
                },
                connection,
                fonts,
                loop_options: LoopOptions::default(),
                switching: Box::new(|_, _| bail!("fixture cannot switch sessions")),
                clipboard: Arc::new(Mutex::new(Clipboard::in_memory())),
                remember: false,
            },
            key,
            event_loop.create_proxy(),
        );
        Ok(Self {
            app: Some(app),
            jobs: Some(jobs),
            worker: Some(worker),
            sent,
            expected: ' ',
            sequence: 0,
            drawn: false,
            swaps_before_frame: 0,
            lost: false,
        })
    }

    fn submit(&mut self, ch: char, crash: bool) -> Result<()> {
        let app = self.app.as_ref().context("missing application")?;
        self.sequence += 1;
        self.expected = ch;
        self.drawn = false;
        self.swaps_before_frame = app.timing.successful_swaps;
        let wire = packet(&fixture(app.geometry.get(), self.sequence, ch));
        self.jobs
            .as_ref()
            .context("missing broker")?
            .try_send(if crash {
                Job::Crash(wire)
            } else {
                Job::Frame(wire)
            })?;
        Ok(())
    }

    fn acked(&self) -> bool {
        self.sent.0.lock().unwrap().iter().any(|message| {
            matches!(message, ClientToServerMsg::RenderFrameAck { seq } if *seq == self.sequence)
        })
    }

    fn stop(&mut self) {
        self.jobs.take();
        if let Some(mut app) = self.app.take() {
            if let Some(mut session) = app.take_session() {
                session.collect();
            }
        }
    }
}

struct Fixture {
    windows: [FixtureWindow; 2],
    deadline: Instant,
    started: bool,
    second: bool,
    survivor_sent: bool,
    failure: Option<anyhow::Error>,
    complete: bool,
}

impl Fixture {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.failure = Some(error);
        event_loop.exit();
    }
}

impl ApplicationHandler<Wake> for Fixture {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let result = (|| -> Result<()> {
            for window in &mut self.windows {
                let app = window.app.as_mut().unwrap();
                ensure!(
                    app.on_resumed(event_loop) == Verdict::Keep,
                    "failed to open fixture window"
                );
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.fail(event_loop, e);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Wake) {
        let Wake::Window(key, wake) = event else {
            return;
        };
        let result = (|| -> Result<()> {
            let window = self
                .windows
                .get_mut(key as usize)
                .context("unknown fixture window")?;
            let frame = matches!(&wake, WindowWake::Frame(_));
            let lost = matches!(&wake, WindowWake::Finished(Ending::Lost));
            if let WindowWake::Finished(ending) = &wake {
                ensure!(lost, "unexpected fixture reader ending: {ending:?}");
            }
            if lost {
                ensure!(key == 0 && self.second, "unexpected disconnected reader");
                ensure!(!window.acked(), "failed reader acknowledged a frame");
                window.lost = true;
            }
            let app = window.app.as_mut().unwrap();
            app.on_wake(wake);
            if frame {
                ensure!(
                    app.state.screen().cell(0, 0).ch == u32::from(window.expected),
                    "wrong glyph or frame was not applied"
                );
                ensure!(window.acked(), "frame acknowledgement missing");
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.fail(event_loop, e);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self
            .windows
            .iter_mut()
            .find(|win| win.app.as_ref().and_then(App::window_id) == Some(id))
        else {
            return;
        };
        let redraw = matches!(&event, WindowEvent::RedrawRequested);
        let app = window.app.as_mut().unwrap();
        if app.on_window_event(event) == Verdict::Close {
            self.fail(event_loop, anyhow!("fixture window unexpectedly closed"));
            return;
        }
        if redraw
            && window.sequence != 0
            && app.timing.successful_swaps > window.swaps_before_frame
            && app.state.screen().cell(0, 0).ch == u32::from(window.expected)
        {
            window.drawn = true;
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let result = (|| -> Result<()> {
            let now = Instant::now();
            ensure!(
                now < self.deadline,
                "fixture did not finish before deadline"
            );
            if !self.started
                && self
                    .windows
                    .iter()
                    .all(|w| w.app.as_ref().unwrap().timing.successful_swaps > 0)
            {
                self.started = true;
                self.windows[0].submit('a', false)?;
                self.windows[1].submit('b', false)?;
            }
            if self.started && !self.second && self.windows.iter().all(|w| w.drawn) {
                self.second = true;
                self.windows[0].submit('x', true)?;
            }
            if self.second && self.windows[0].lost && !self.survivor_sent {
                self.survivor_sent = true;
                self.windows[1].submit('c', false)?;
            }
            if self.survivor_sent && self.windows[1].drawn {
                let healthy = &mut self.windows[1];
                let app = healthy.app.as_mut().unwrap();
                app.press(keyboard::Press::new(
                    Key::Character("q".into()),
                    ModifiersState::empty(),
                ));
                ensure!(healthy.sent.0.lock().unwrap().iter().any(|msg| {
                    matches!(msg, ClientToServerMsg::Key { key, .. } if *key == KeyWithModifier::new(BareKey::Char('q')))
                }), "keyboard input did not reach the simulated server");
                self.complete = true;
                event_loop.exit();
                return Ok(());
            }
            let mut deadline = self.deadline;
            for window in &mut self.windows {
                if let Some(next) = window.app.as_mut().unwrap().wake_deadline(now) {
                    deadline = deadline.min(next);
                }
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            Ok(())
        })();
        if let Err(e) = result {
            self.fail(event_loop, e);
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        // EGL surfaces must be dropped before the compositor connection.
        for window in &mut self.windows {
            window.stop();
        }
    }
}

#[test]
#[ignore = "opt-in graphical fixture; requires reader_lab and Wayland or X11"]
fn isolated_render_frames_reach_windows_and_survive_a_peer_failure() -> Result<()> {
    let lab = helper_path()?;
    let mut builder = EventLoop::<Wake>::with_user_event();
    winit::platform::wayland::EventLoopBuilderExtWayland::with_any_thread(&mut builder, true);
    winit::platform::x11::EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
    let event_loop = builder.build()?;
    let mut fixture = Fixture {
        windows: [
            FixtureWindow::start(0, &lab, &event_loop)?,
            FixtureWindow::start(1, &lab, &event_loop)?,
        ],
        deadline: Instant::now() + Duration::from_secs(20),
        started: false,
        second: false,
        survivor_sent: false,
        failure: None,
        complete: false,
    };
    event_loop.run_app(&mut fixture)?;
    for window in &mut fixture.windows {
        window.stop();
        window
            .worker
            .take()
            .unwrap()
            .join()
            .map_err(|_| anyhow!("broker thread panicked"))??;
    }
    if let Some(e) = fixture.failure {
        return Err(e);
    }
    ensure!(fixture.complete, "fixture did not complete");
    assert!(
        !fixture.windows[0].acked(),
        "failed helper produced an acknowledgement"
    );
    assert!(fixture.windows[1].acked());
    Ok(())
}
