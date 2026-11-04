//! Audio playback with rodio on its own thread. A new request stops what
//! is playing and plays its files one after another (autoplay order).
//!
//! The thread reads the files (up to 100 MiB each) from the account
//! database on a connection of its own, so the window never waits for
//! a file, nor for the app's connection while a sync holds it.

use std::io::Cursor;
use std::sync::mpsc;

use inza_core::Store;

pub struct Audio {
    /// Blobs to play, by SHA-256.
    tx: mpsc::Sender<Vec<String>>,
}

impl Audio {
    /// `connect` opens the thread's connection, on the first request.
    pub fn start(connect: impl Fn() -> Result<Store, String> + Send + 'static) -> Audio {
        let (tx, rx) = mpsc::channel::<Vec<String>>();
        let _ = std::thread::Builder::new()
            .name("inza-audio".into())
            .spawn(move || {
                let mut store: Option<Store> = None;
                // Opened on the first request, so a machine without an output
                // device costs nothing until something plays.
                let mut sink: Option<rodio::MixerDeviceSink> = None;
                let mut player: Option<rodio::Player> = None;
                for list in rx {
                    if let Some(p) = player.take() {
                        p.stop();
                    }
                    if list.is_empty() {
                        continue;
                    }
                    if sink.is_none() {
                        match rodio::DeviceSinkBuilder::open_default_sink() {
                            Ok(mut s) => {
                                s.log_on_drop(false);
                                sink = Some(s);
                            }
                            Err(err) => {
                                eprintln!("inza-desktop: no audio output: {err}");
                                continue;
                            }
                        }
                    }
                    let Some(s) = &sink else { continue };
                    if store.is_none() {
                        match connect() {
                            Ok(st) => store = Some(st),
                            Err(err) => {
                                eprintln!("inza-desktop: audio: {err}");
                                continue;
                            }
                        }
                    }
                    let Some(st) = &store else { continue };
                    let p = rodio::Player::connect_new(s.mixer());
                    // Not on this device: skipped.
                    for bytes in list.iter().filter_map(|h| st.get_media(h).ok().flatten()) {
                        match rodio::Decoder::new(Cursor::new(bytes)) {
                            Ok(d) => p.append(d),
                            Err(err) => eprintln!("inza-desktop: cannot play an audio file: {err}"),
                        }
                    }
                    player = Some(p);
                }
            });
        Audio { tx }
    }

    /// Plays these blobs in order, stopping anything that plays.
    pub fn play(&self, sha256s: Vec<String>) {
        let _ = self.tx.send(sha256s);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Vec::new());
    }
}
