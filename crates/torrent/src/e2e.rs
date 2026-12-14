//! Whole-engine test on loopback only: a seeder, an HTTP tracker and a
//! downloader that starts from nothing but a magnet link.

use std::{sync::Arc, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use vpnnet::loopback::LoopbackNet;

use crate::{Options, Session, metainfo};

fn content(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u32).wrapping_mul(2654435761).rotate_left(seed as u32) as u8 ^ seed).collect()
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_selected_file_from_magnet_and_resumes() {
    let (sample, episode, extra) = (content(1, 70_000), content(2, 1_500_000), content(3, 90_000));
    let options = Options { enable_dht: false, ..Options::default() };

    // Seeder with complete data on disk.
    let seed_root = tempfile::tempdir().unwrap();
    let peer_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_port = peer_listener.local_addr().unwrap().port();
    let tracker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tracker_url = format!("http://127.0.0.1:{}/announce", tracker.local_addr().unwrap().port());
    let torrent_bytes = metainfo::tests::build(
        "Show.S01",
        32 * 1024,
        &[("Sample/sample.mkv", &sample), ("Show.S01E01.mkv", &episode), ("extras.nfo", &extra)],
        Some(&tracker_url),
    );
    let meta = metainfo::parse_torrent(&torrent_bytes).unwrap();
    let seed_dir = seed_root.path().join(metainfo::hex(&meta.info_hash)).join("Show.S01");
    std::fs::create_dir_all(seed_dir.join("Sample")).unwrap();
    std::fs::write(seed_dir.join("Sample/sample.mkv"), &sample).unwrap();
    std::fs::write(seed_dir.join("Show.S01E01.mkv"), &episode).unwrap();
    std::fs::write(seed_dir.join("extras.nfo"), &extra).unwrap();
    let seeder = Session::new(Arc::new(LoopbackNet::new()), seed_root.path().to_path_buf(), options.clone());
    let seeding = seeder.add_metainfo(&torrent_bytes).unwrap();
    assert!(seeding.ready());
    for file in seeding.files() {
        seeding.download_file(file.index);
    }
    wait_until("seeder to verify its files", || seeding.files().iter().all(|f| f.bytes_completed == f.length)).await;
    assert_eq!(seeding.stats().bytes_read, 0);

    let incoming = seeding.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = peer_listener.accept().await {
            incoming.accept_incoming(Box::new(stream));
        }
    });
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = tracker.accept().await {
            let mut request = vec![0u8; 4096];
            let _ = stream.read(&mut request).await;
            let mut body = b"d8:intervali60e5:peers6:".to_vec();
            body.extend_from_slice(&[127, 0, 0, 1]);
            body.extend_from_slice(&peer_port.to_be_bytes());
            body.push(b'e');
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            let _ = stream.shutdown().await;
        }
    });

    // Downloader knows only the magnet link.
    let leech_root = tempfile::tempdir().unwrap();
    let leecher = Session::new(Arc::new(LoopbackNet::new()), leech_root.path().to_path_buf(), options.clone());
    let magnet = format!(
        "magnet:?xt=urn:btih:{}&dn=Show.S01&tr={}",
        metainfo::hex(&meta.info_hash),
        tracker_url.replace(':', "%3A").replace('/', "%2F")
    );
    let download = leecher.add_magnet(&magnet).unwrap();
    assert!(!download.ready());
    tokio::time::timeout(Duration::from_secs(20), download.wait_ready()).await.expect("metadata from peer");
    assert_eq!(download.name(), "Show.S01");
    assert_eq!(metainfo::parse_torrent(&download.metainfo().unwrap()).unwrap().info_hash, meta.info_hash);
    let files = download.files();
    assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["Show.S01/Sample/sample.mkv", "Show.S01/Show.S01E01.mkv", "Show.S01/extras.nfo"]);

    // Nothing is fetched until a file is wanted.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(download.stats().bytes_read, 0);
    download.download_file(1);
    wait_until("episode download", || download.files()[1].bytes_completed == episode.len() as u64).await;
    let on_disk = std::fs::read(download.storage_dir().join("Show.S01/Show.S01E01.mkv")).unwrap();
    assert!(on_disk == episode, "downloaded bytes differ from the source");
    let files = download.files();
    assert!(files[1].wanted && !files[0].wanted && !files[2].wanted);
    assert!(files[0].bytes_completed < files[0].length, "unwanted file must not be fully fetched");
    assert_eq!(download.left(), 0);
    assert!(download.stats().connected_seeders >= 1);
    wait_until("seeder upload accounting", || seeding.stats().bytes_written >= episode.len() as u64).await;
    leecher.close();
    seeder.close();

    // A new session finds the verified data on disk and needs no peers.
    let resumed_session = Session::new(Arc::new(LoopbackNet::new()), leech_root.path().to_path_buf(), options);
    let resumed = resumed_session.add_metainfo(&torrent_bytes).unwrap();
    resumed.download_file(1);
    wait_until("resume check", || resumed.files()[1].bytes_completed == episode.len() as u64).await;
    assert_eq!(resumed.stats().bytes_read, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_corrupt_data_from_peers() {
    let data = content(9, 200_000);
    let tracker_less = metainfo::tests::build("movie.mkv", 16 * 1024, &[("", &data)], None);
    let meta = metainfo::parse_torrent(&tracker_less).unwrap();
    let options = Options { enable_dht: false, ..Options::default() };

    // The seeder's file has one flipped byte after it verified its copy.
    let seed_root = tempfile::tempdir().unwrap();
    let seed_dir = seed_root.path().join(metainfo::hex(&meta.info_hash));
    std::fs::create_dir_all(&seed_dir).unwrap();
    std::fs::write(seed_dir.join("movie.mkv"), &data).unwrap();
    let seeder = Session::new(Arc::new(LoopbackNet::new()), seed_root.path().to_path_buf(), options.clone());
    let seeding = seeder.add_metainfo(&tracker_less).unwrap();
    seeding.download_file(0);
    wait_until("seeder verify", || seeding.left() == 0 && seeding.files()[0].bytes_completed == data.len() as u64).await;
    let mut corrupt = data.clone();
    corrupt[100_000] ^= 0xFF;
    std::fs::write(seed_dir.join("movie.mkv"), &corrupt).unwrap();

    let leech_root = tempfile::tempdir().unwrap();
    let leecher = Session::new(Arc::new(LoopbackNet::new()), leech_root.path().to_path_buf(), options);
    let download = leecher.add_metainfo(&tracker_less).unwrap();
    download.download_file(0);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = seeding.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            incoming.accept_incoming(Box::new(stream));
        }
    });
    download.add_peers(vec![addr]);

    let bad_piece = 100_000 / (16 * 1024);
    let good_bytes = data.len() as u64 - meta.info.piece_len(bad_piece as u32) as u64;
    wait_until("all good pieces", || download.files()[0].bytes_completed == good_bytes).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(download.files()[0].bytes_completed, good_bytes, "the corrupt piece must never be accepted");
    assert!(download.left() > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn streams_a_file_in_playing_order_while_it_downloads() {
    let data = content(5, 6_000_000);
    let bytes = metainfo::tests::build("film.mkv", 16 * 1024, &[("", &data)], None);
    let meta = metainfo::parse_torrent(&bytes).unwrap();
    let options = Options { enable_dht: false, ..Options::default() };

    let seed_root = tempfile::tempdir().unwrap();
    let seed_dir = seed_root.path().join(metainfo::hex(&meta.info_hash));
    std::fs::create_dir_all(&seed_dir).unwrap();
    std::fs::write(seed_dir.join("film.mkv"), &data).unwrap();
    let seeder = Session::new(Arc::new(LoopbackNet::new()), seed_root.path().to_path_buf(), options.clone());
    let seeding = seeder.add_metainfo(&bytes).unwrap();
    seeding.download_file(0);
    wait_until("seeder verify", || seeding.files()[0].bytes_completed == data.len() as u64).await;

    // The seeder is reached through a slow link, so the order of pieces is observable.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = seeding.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (near, far) = tokio::io::duplex(64 * 1024);
            incoming.accept_incoming(Box::new(far));
            tokio::spawn(async move {
                let (mut from_peer, mut to_peer) = stream.into_split();
                let (mut from_seed, mut to_seed) = tokio::io::split(near);
                tokio::spawn(async move { tokio::io::copy(&mut from_peer, &mut to_seed).await });
                let mut chunk = vec![0u8; 32 * 1024];
                while let Ok(n) = from_seed.read(&mut chunk).await {
                    if n == 0 || to_peer.write_all(&chunk[..n]).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(12)).await;
                }
            });
        }
    });

    let leech_root = tempfile::tempdir().unwrap();
    let leecher = Session::new(Arc::new(LoopbackNet::new()), leech_root.path().to_path_buf(), options);
    let download = leecher.add_metainfo(&bytes).unwrap();
    assert_eq!(download.available_from(0, 0), 0);
    // Asking to stream is enough to start the file; nothing else marked it as wanted.
    download.stream_from(0, 0);
    download.add_peers(vec![addr]);

    let start = tokio::time::timeout(Duration::from_secs(20), download.read_file(0, 0, 100_000)).await.unwrap().unwrap();
    assert!(!start.is_empty() && start[..] == data[..start.len()]);
    // The beginning and the end of the file arrive long before the middle.
    // A read returns what is verified so far, so the last bytes may take more than one.
    let mut tail = Vec::new();
    while tail.len() < 10_000 {
        let part = tokio::time::timeout(Duration::from_secs(20), download.read_file(0, 5_990_000 + tail.len() as u64, 100_000)).await.unwrap().unwrap();
        assert!(!part.is_empty());
        tail.extend(part);
    }
    assert!(tail[..] == data[5_990_000..]);
    let done = download.files()[0].bytes_completed;
    assert!(done < 3_000_000, "start and end were readable only after {done} bytes");
    assert!(download.available_from(0, 0) >= start.len() as u64);

    // A seek moves the download: the new position is served while the gap before it is still missing.
    let seek = 3_000_000;
    let middle = tokio::time::timeout(Duration::from_secs(20), download.read_file(0, seek, 50_000)).await.unwrap().unwrap();
    assert!(middle[..] == data[seek as usize..seek as usize + middle.len()]);
    assert!(download.available_from(0, 0) < seek, "the file was not fetched around the new position");
    assert!(download.read_file(0, data.len() as u64, 10).await.unwrap().is_empty());
    assert!(download.read_file(7, 0, 10).await.is_err());

    // Everything still arrives, and it is what the seeder has.
    download.stop_streaming();
    wait_until("the whole film", || download.left() == 0 && download.files()[0].bytes_completed == data.len() as u64).await;
    assert!(std::fs::read(download.storage_dir().join("film.mkv")).unwrap() == data);
    download.stop();
    assert!(download.read_file(0, 0, 10).await.is_ok(), "verified data stays readable");
}
