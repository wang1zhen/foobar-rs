//! Lists the output devices the player offers.

fn main() {
    match fb_audio::worker::output_devices() {
        Ok(devices) => {
            for device in devices {
                println!("{}\t{}", device.id, device.name);
            }
        }
        Err(err) => eprintln!("{err}"),
    }
}
