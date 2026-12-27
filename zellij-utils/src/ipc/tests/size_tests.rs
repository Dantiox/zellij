use super::super::{
    read_protobuf_message, write_protobuf_message, ClientToServerMsg, ProtoClientToServerMsg,
    ProtoServerToClientMsg, ServerToClientMsg,
};
use crate::input::actions::Action;
use crate::structured_render::{
    FrameBuilder, GraphicsMedium, GraphicsRecord, GRAPHICS_FORMAT_RGBA8,
};
use prost::Message;

fn roundtrip<M: Message + Default + PartialEq>(name: &str, msg: M) {
    let mut wire = Vec::new();
    write_protobuf_message(&mut wire, &msg).expect("encode fixture");
    println!("{name}: {} wire bytes", wire.len());
    assert_eq!(wire.len(), msg.encoded_len() + 4);
    let mut stream = &wire[..];
    let decoded: M = read_protobuf_message(&mut stream).expect("decode fixture");
    assert!(decoded == msg);
    assert!(stream.is_empty());
}

#[test]
fn utf8_paste_and_inline_graphics_roundtrip() {
    let paste = ClientToServerMsg::Action {
        action: Action::Paste {
            chars: "界\n".repeat(1024 * 1024),
            pane_id: None,
        },
        terminal_id: None,
        client_id: None,
        is_cli_client: false,
    };
    roundtrip("4 MiB UTF-8 paste", ProtoClientToServerMsg::from(paste));
    let image = GraphicsRecord::Residency {
        id: 1,
        width: 1920,
        height: 1080,
        format: GRAPHICS_FORMAT_RGBA8,
        medium: GraphicsMedium::Inline,
        byte_len: 1920 * 1080 * 4,
        data: vec![0x80; 1920 * 1080 * 4],
    };
    let mut builder = FrameBuilder::new(240, 80, 1);
    builder.extend_graphics([&image]);
    let render = ServerToClientMsg::RenderFrame {
        frame: builder.finish(),
    };
    roundtrip("1080p inline RGBA", ProtoServerToClientMsg::from(render));
}
