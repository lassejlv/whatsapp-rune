//! Chats on disk: an append-only log of [`Update`]s, one JSON line each, replayed at launch.
//! A writer thread owns the file, so nothing on the UI thread touches the disk after launch.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};

use crate::model::Update;

/// The app's identifier, which names its folder under the user's application data.
pub const APP_ID: &str = "whatsapp-rune";
const LOG: &str = "chats.jsonl";
/// The WhatsApp session: keys and device identity, kept by the protocol library.
pub const SESSION: &str = "session.db";
/// Fetched and sent files, and profile pictures, each in a folder beside the log.
pub const MEDIA: &str = "media";
pub const AVATARS: &str = "avatars";

pub fn data_dir() -> Option<PathBuf> {
    rune::dirs::AppDirs::new(APP_ID).map(|d| d.data().to_path_buf())
}

/// Every update logged so far. A line that doesn't parse (a torn last write) is skipped.
pub fn load(dir: &Path) -> Vec<Update> {
    let Ok(file) = File::open(dir.join(LOG)) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
        .collect()
}

enum Op {
    Append(Vec<Update>),
    /// Replace the log with these updates: a compacted snapshot, or nothing after a logout.
    Rewrite(Vec<Update>),
}

#[derive(Clone)]
pub struct Store {
    tx: Sender<Op>,
}

impl Store {
    pub fn open(dir: PathBuf) -> Store {
        let (tx, rx) = mpsc::channel::<Op>();
        std::thread::Builder::new()
            .name("store".into())
            .spawn(move || {
                let _ = fs::create_dir_all(&dir);
                let path = dir.join(LOG);
                let mut log = append_to(&path);
                for op in rx {
                    match op {
                        Op::Append(updates) => {
                            if let Some(out) = log.as_mut() {
                                let _ = write_all(out, &updates);
                            }
                        }
                        Op::Rewrite(updates) => {
                            // Written beside the log and renamed over it, so a crash leaves one whole file.
                            // It reaches the disk before the rename, or a crash could leave
                            // an empty log under the old name.
                            let tmp = dir.join(format!("{LOG}.tmp"));
                            let written = File::create(&tmp).and_then(|file| {
                                let mut out = BufWriter::new(file);
                                write_all(&mut out, &updates)?;
                                out.into_inner().map_err(|e| e.into_error())?.sync_all()
                            });
                            if written.is_ok() && fs::rename(&tmp, &path).is_ok() {
                                // And so does the rename itself.
                                let _ = File::open(&dir).and_then(|d| d.sync_all());
                                log = append_to(&path);
                            }
                        }
                    }
                }
            })
            .expect("the store thread starts");
        Store { tx }
    }

    pub fn append(&self, updates: Vec<Update>) {
        if !updates.is_empty() {
            let _ = self.tx.send(Op::Append(updates));
        }
    }

    pub fn rewrite(&self, updates: Vec<Update>) {
        let _ = self.tx.send(Op::Rewrite(updates));
    }
}

fn append_to(path: &Path) -> Option<BufWriter<File>> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
        .map(BufWriter::new)
}

fn write_all(out: &mut BufWriter<File>, updates: &[Update]) -> std::io::Result<()> {
    for update in updates {
        serde_json::to_writer(&mut *out, update)?;
        out.write_all(b"\n")?;
    }
    out.flush()
}
