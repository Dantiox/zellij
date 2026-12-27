//! Linux-only synthetic IPC experiment. Never linked into the terminal.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> anyhow::Result<()> {
    linux::run()
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("reader_lab requires Linux x86-64");
}

// The shared framing tests refer to the utility crate's local IPC aliases.
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod ipc {
    pub use zellij_utils::client_server_contract::client_server_contract::ClientToServerMsg as ProtoClientToServerMsg;
    pub use zellij_utils::ipc::ClientToServerMsg;
}
