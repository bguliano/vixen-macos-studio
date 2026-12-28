//! Touches the real audio system. Ignored by default; never run in normal test runs.
#[test]
#[ignore]
fn lists_real_output_devices() {
    println!("{:?}", vixen_audio::output_devices());
}

/// Upstream VIX-4073: closing the output ends its callback and releases the decoded audio. cpal keeps a stream on a
/// named device alive after it is dropped, so this needs a real one. Nothing plays; the device only gets silence.
#[test]
#[ignore]
fn closing_a_named_device_releases_the_clip_and_its_callback() {
    use std::sync::Arc;
    use std::time::Duration;
    let name = vixen_audio::output_devices().into_iter().next().expect("an output device");
    let clip = Arc::new(vixen_audio::AudioClip::from_interleaved(vec![0.0; 48_000 * 2], 2, 48_000));
    let released = Arc::downgrade(&clip);
    let player = vixen_audio::AudioPlayer::new(Some(&name));
    player.set_clip(clip);
    assert_eq!(player.last_error(), None);
    std::thread::sleep(Duration::from_millis(300));
    assert!(player.frames_rendered() > 0, "the device should be pulling audio");
    drop(player);
    assert!(released.upgrade().is_none(), "the closed output still holds the clip");
}
