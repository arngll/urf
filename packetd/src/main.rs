mod config;
mod modem_adapter;
mod port;

pub mod modem {
    tonic::include_proto!("modem");
}

fn main() {
    println!("ukza");
}
