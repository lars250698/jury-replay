//! Lists the ONVIF cameras on this computer's networks; with a user name and
//! password, also asks the first one for its stream address:
//! `cargo run -p onvif --example discover [-- USER PASSWORD]`
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("networks: {:?}", onvif::local_ipv4());
    let cams = onvif::discover(Duration::from_secs(3));
    if cams.is_empty() {
        println!("no ONVIF cameras answered");
    }
    for c in &cams {
        println!("{}  {}  {}", c.name, c.host, c.address);
    }
    if let (Some(cam), [user, password]) = (cams.first(), args.as_slice()) {
        match onvif::stream_address(&cam.address, user, password) {
            Ok(uri) => println!("stream: {uri}"),
            Err(e) => println!("{}: {e}", cam.name),
        }
    }
}
