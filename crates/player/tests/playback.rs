//! Plays a locally generated, silent test clip and checks real decoded frames.

use std::{process::Command, sync::mpsc, time::Duration};

use player::{Player, PlayerEvent};

#[test]
fn plays_a_local_file_and_renders_frames() {
    let dir = std::env::temp_dir().join(format!("lichtsaal-player-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("clip.mkv");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=duration=3:size=320x180:rate=24", "-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("ffmpeg is not available; skipping");
        return;
    }

    let player = Player::new().unwrap();
    let (events_tx, events) = mpsc::channel();
    player.on_event(move |event| {
        let _ = events_tx.send(event);
    });
    let (frames_tx, frames) = mpsc::channel();
    player
        .enable_video(move || {
            let _ = frames_tx.send(());
        })
        .unwrap();
    assert!(!player.state().active);
    assert!(player.play("ftp://example.invalid/x", None, 0.0, None).is_err());

    player.play(clip.to_str().unwrap(), Some("Test, \"clip\""), 1.0, None).unwrap();
    assert_eq!(events.recv_timeout(Duration::from_secs(10)).unwrap(), PlayerEvent::Loaded);

    let mut buffer = vec![0u8; 320 * 180 * 4];
    let mut drawn = false;
    for _ in 0..50 {
        frames.recv_timeout(Duration::from_secs(5)).unwrap();
        if player.render_frame(&mut buffer, 320, 180).unwrap() {
            drawn = true;
            break;
        }
    }
    assert!(drawn, "no frame was rendered");
    let distinct: std::collections::HashSet<_> = buffer.as_chunks::<4>().0.iter().collect();
    assert!(distinct.len() > 8, "the test pattern has many colours, got {}", distinct.len());
    assert!(buffer.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0xFF));

    let state = player.state();
    assert!(state.active);
    assert_eq!(state.title, "Test, \"clip\"");
    assert_eq!((state.width, state.height), (320, 180));
    assert!((state.duration - 3.0).abs() < 0.2, "duration {}", state.duration);
    assert!(state.position >= 0.9, "start offset was ignored: {}", state.position);

    player.set_subtitle_size(1.3).unwrap();
    assert!((player.subtitle_size() - 1.3).abs() < 0.001);
    player.set_subtitle_delay(-0.25).unwrap();
    assert_eq!(player.subtitle_delay(), -0.25);
    assert!(player.set_subtitle_delay(11.).is_err());
    assert!(player.set_speed(f64::NAN).is_err());
    player.set_speed(1.5).unwrap();
    assert_eq!(player.speed(), 1.5);
    assert!(player.render_strided(&mut buffer, 320, 180, 3072).is_err());
    player.set_paused(true).unwrap();
    assert!(player.state().paused);
    player.set_paused(false).unwrap();
    player.seek_to(2.5).unwrap();
    loop {
        match events.recv_timeout(Duration::from_secs(10)).unwrap() {
            PlayerEvent::Finished => break,
            PlayerEvent::Failed(error) => panic!("playback failed: {error}"),
            PlayerEvent::Loaded => {}
        }
    }
    assert!(player.take_finished());
    assert!(!player.take_finished());
    drop(player);
    let _ = std::fs::remove_dir_all(&dir);
}
