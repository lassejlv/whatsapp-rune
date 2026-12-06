//! Chats on disk: an append-only log of [`Update`]s, one JSON line each, replayed at launch.
//! A writer thread owns the file, so nothing on the UI thread touches the disk after launch.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, Once};
use std::time::Duration;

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

/// Every update logged so far. A line that doesn't parse (a torn last write, or bytes that
/// aren't text) is skipped, and the lines after it still count.
pub fn load(dir: &Path) -> Vec<Update> {
    let Ok(file) = File::open(dir.join(LOG)) else {
        return Vec::new();
    };
    BufReader::new(file)
        .split(b'\n')
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_slice(&line).ok())
        .collect()
}

enum Op {
    Append(Vec<Update>),
    /// Replace the log with these updates: a compacted snapshot, or nothing after a logout.
    Rewrite(Vec<Update>),
    /// Answers once everything sent before it is written.
    Flush(Sender<()>),
}

/// Every open store's queue, so what is still queued when the app quits is written first.
static OPEN: Mutex<Vec<Sender<Op>>> = Mutex::new(Vec::new());
/// How long quitting waits for the queue to be written.
const FLUSH_WAIT: Duration = Duration::from_secs(3);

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
                        Op::Flush(done) => {
                            let _ = done.send(());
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
        if let Ok(mut open) = OPEN.lock() {
            open.push(tx.clone());
        }
        // The app quits by ending the process, which doesn't wait for the writer thread.
        static AT_EXIT: Once = Once::new();
        AT_EXIT.call_once(|| {
            // SAFETY: `flush_all` is a plain function that lives as long as the process.
            unsafe { atexit(flush_all) };
        });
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

/// Waits until everything sent so far is written, or the wait runs out.
fn flush(tx: &Sender<Op>) {
    let (done, written) = mpsc::channel();
    if tx.send(Op::Flush(done)).is_ok() {
        let _ = written.recv_timeout(FLUSH_WAIT);
    }
}

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> std::ffi::c_int;
}

/// Runs as the process ends: what the writers still have queued is written first.
extern "C" fn flush_all() {
    let open = OPEN.lock().map(|o| o.clone()).unwrap_or_default();
    for tx in &open {
        flush(tx);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{APP_ID}-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read(chat: &str) -> Update {
        Update::Read { chat: chat.into() }
    }

    fn chats(updates: &[Update]) -> Vec<String> {
        updates
            .iter()
            .filter_map(|u| match u {
                Update::Read { chat } => Some(chat.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_line_that_is_not_text_skips_only_itself() {
        let dir = scratch("bad-line");
        let mut log = Vec::new();
        log.extend(serde_json::to_vec(&read("a")).unwrap());
        log.extend(b"\n\xff\xfe not text\n");
        log.extend(serde_json::to_vec(&read("b")).unwrap());
        log.extend(b"\n");
        fs::write(dir.join(LOG), log).unwrap();
        assert_eq!(chats(&load(&dir)), ["a", "b"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flush_waits_for_what_was_queued() {
        let dir = scratch("flush");
        let store = Store::open(dir.clone());
        store.rewrite(vec![read("a")]);
        store.append(vec![read("b"), read("c")]);
        flush(&store.tx);
        assert_eq!(chats(&load(&dir)), ["a", "b", "c"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
