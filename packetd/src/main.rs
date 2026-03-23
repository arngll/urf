//! Multi-protocol packet radio node daemon.
//!
//! Connects to timberwolf softmodem via gRPC, spawns per-port OS threads
//! for frame processing, and routes traffic between AX.25, ARNGLL, and
//! NET/ROM protocols.  The protocol crate provides all pure logic; this
//! crate handles I/O, configuration, and thread orchestration.

mod config;
mod modem_adapter;
mod port;

pub mod modem {
    tonic::include_proto!("modem");
}

fn main() {
    println!("ukza");
}
