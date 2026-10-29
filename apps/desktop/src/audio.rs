//! Audio playback with rodio on its own thread. A new request stops what
//! is playing and plays its files one after another (autoplay order).

use std::io::Cursor;
use std::sync::mpsc;

pub struct Audio {
    tx: mpsc::Sender<Vec<Vec<u8>>>,
}

impl Audio {
    pub fn start() -> Audio {
        let (tx, rx) = mpsc::channel::<Vec<Vec<u8>>>();
        let _ = std::thread::Builder::new()
            .name("inza-audio".into())
            .spawn(move || {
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
                    let p = rodio::Player::connect_new(s.mixer());
                    for bytes in list {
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

    /// Plays these files in order, stopping anything that plays.
    pub fn play(&self, files: Vec<Vec<u8>>) {
        let _ = self.tx.send(files);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Vec::new());
    }
}
