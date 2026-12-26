use super::{Client, ProxySink, Wake};
use crate::session::client_loop::{run_with_sink, Ending, LoopOptions, RenderSink};
use crate::session::connection::{
    test_attach_at, Capabilities, Connection, Geometry, MessageSource,
};
use crate::testing::test_server::FakeServer;
use std::io::ErrorKind;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;
use winit::event_loop::EventLoop;
use zellij_utils::ipc::{ClientToServerMsg, ExitReason, IpcReceiveError, ServerToClientMsg};

const WAIT: Duration = Duration::from_secs(10);
const HANDSHAKE: usize = 8;

fn connect(server: &FakeServer) -> anyhow::Result<Connection> {
    test_attach_at(
        &server.path,
        "reader-test",
        Geometry {
            rows: 40,
            cols: 120,
            cell_width: 10,
            cell_height: 20,
        },
        Capabilities::default(),
    )
}

// Probe on the reader itself, before delegating to the actual IPC receiver.
struct CheckedSource {
    source: Box<dyn MessageSource>,
    ready: Option<Sender<()>>,
}

impl MessageSource for CheckedSource {
    fn recv_msg(&mut self) -> Result<ServerToClientMsg, IpcReceiveError> {
        if let Some(ready) = self.ready.take() {
            assert_eq!(
                std::fs::File::open("/dev/null").unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
            assert_eq!(
                std::net::UdpSocket::bind("127.0.0.1:0").unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
            ready.send(()).expect("test coordinator is alive");
        }
        self.source.recv_msg()
    }
}

struct RejectSetup(Option<Ending>);

impl RenderSink for RejectSetup {
    fn prepare_reader(&self) -> anyhow::Result<()> {
        anyhow::bail!("simulated setup failure")
    }
    fn frame(&mut self, _: Vec<u8>) -> bool {
        panic!("delivered frame after setup failure")
    }
    fn finished(&mut self, ending: Ending) -> bool {
        self.0 = Some(ending);
        true
    }
    fn acknowledges_frames(&self) -> bool {
        true
    }
}

struct NoRead;
impl MessageSource for NoRead {
    fn recv_msg(&mut self) -> Result<ServerToClientMsg, IpcReceiveError> {
        panic!("received data after setup failure")
    }
}

fn verify_failed_connection() -> anyhow::Result<()> {
    let server = FakeServer::spawn(|side| side.expect(HANDSHAKE + 1));
    let mut connection = connect(&server)?;
    connection.receiver = Box::new(NoRead);
    let mut sink = RejectSetup(None);
    let result = run_with_sink(connection, LoopOptions::default(), &mut sink);
    assert!(matches!(result, Err(e) if e.to_string() == "simulated setup failure"));
    assert_eq!(
        sink.0,
        Some(Ending::Failed("simulated setup failure".into()))
    );
    assert!(matches!(
        server.finish().last(),
        Some(ClientToServerMsg::ClientExited)
    ));
    Ok(())
}

#[test]
#[ignore = "needs a Wayland or X11 event loop, run explicitly in desktop CI"]
fn desktop_readers_enforce_policy_before_receiving() -> anyhow::Result<()> {
    let mut builder = EventLoop::<Wake>::with_user_event();
    winit::platform::wayland::EventLoopBuilderExtWayland::with_any_thread(&mut builder, true);
    winit::platform::x11::EventLoopBuilderExtX11::with_any_thread(&mut builder, true);
    let event_loop = builder.build()?;
    let dir = tempfile::tempdir()?;
    let mut readers = Vec::new();
    for key in [1, 2] {
        let (release, wait) = mpsc::channel();
        let server = FakeServer::spawn(move |side| {
            side.expect(HANDSHAKE);
            wait.recv_timeout(WAIT)
                .expect("coordinator released reader");
            side.send(ServerToClientMsg::UnblockInputThread);
            side.send(ServerToClientMsg::Exit {
                exit_reason: ExitReason::NormalDetached,
            });
            side.expect(1);
        });
        let (ready, probe) = mpsc::channel();
        let mut connection = connect(&server)?;
        connection.receiver = Box::new(CheckedSource {
            source: connection.receiver,
            ready: Some(ready),
        });
        let path = dir.path().join(format!("{key}.jsonl"));
        let options = LoopOptions {
            record_path: Some(path.clone()),
            ..LoopOptions::default()
        };
        let client = Client::spawn(
            connection,
            options,
            ProxySink {
                proxy: event_loop.create_proxy(),
                key,
            },
        );
        probe.recv_timeout(WAIT)?;
        readers.push((client, server, release, path));
    }

    // Both real reader threads are live while a separate setup fails.
    std::fs::File::open("/dev/null")?;
    std::net::UdpSocket::bind("127.0.0.1:0")?;
    verify_failed_connection()?;
    for (client, server, release, path) in readers {
        release.send(())?;
        let outcome = client.join()?;
        assert_eq!(outcome.exit_reason, Some(ExitReason::NormalDetached));
        assert_eq!(outcome.recorded_messages, 2);
        assert_eq!(std::fs::read_to_string(path)?.lines().count(), 3);
        assert!(matches!(
            server.finish().last(),
            Some(ClientToServerMsg::ClientExited)
        ));
    }
    Ok(())
}
