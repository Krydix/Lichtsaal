//! Plays a file muted for a few seconds and prints what the audio path looks like.
fn main() {
    let file = std::env::args().nth(1).expect("file");
    let player = player::Player::new().unwrap();
    player.set_muted(true).unwrap();
    player.play(&file, None, 60.0, None).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(4));
    for name in ["current-ao", "audio-codec-name", "audio-params/channels", "audio-out-params/channels", "audio-device", "aid", "volume", "mute", "ao-volume", "time-pos"] {
        println!("{name}: {:?}", player.property(name));
    }
}
