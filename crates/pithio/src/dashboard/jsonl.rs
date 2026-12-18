//! Incremental reads of complete lines in the dashboard's append-only logs.

use std::fs::{File, Metadata};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::time::SystemTime;

#[derive(Default)]
pub(super) struct Cursor {
    stamp: Option<(u64, SystemTime)>,
    created: Option<SystemTime>,
    end: u64,
    checkpoint: Vec<u8>,
}

impl Cursor {
    pub(super) fn current_missing(&self) -> bool {
        self.stamp.is_none()
    }

    pub(super) fn current(&self, meta: &Metadata) -> bool {
        meta.modified().is_ok_and(|t| self.stamp == Some((meta.len(), t)))
    }

    pub(super) fn read(&mut self, file: File, meta: &Metadata, mut accept: impl FnMut(Option<&[u8]>)) -> bool {
        let stamp = meta.modified().ok().map(|t| (meta.len(), t));
        if stamp.is_some() && self.stamp == stamp {
            return false;
        }
        let mut reader = BufReader::new(file);
        let created = meta.created().ok();
        let continued = self.stamp.is_some_and(|(len, _)| meta.len() > len)
            && self.created == created
            && reader.seek(SeekFrom::Start(self.end - self.checkpoint.len() as u64)).is_ok()
            && {
                let mut bytes = vec![0; self.checkpoint.len()];
                reader.read_exact(&mut bytes).is_ok() && bytes == self.checkpoint
            };
        if !continued {
            if reader.seek(SeekFrom::Start(0)).is_err() {
                return false;
            }
            self.end = 0;
            self.checkpoint.clear();
            accept(None);
        }
        let mut line = Vec::new();
        let mut reader = reader.take(meta.len() - self.end);
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(n) if line.ends_with(b"\n") => {
                    self.end += n as u64;
                    let tail = &line[n.saturating_sub(128)..];
                    self.checkpoint.clear();
                    self.checkpoint.extend_from_slice(tail);
                    accept(Some(&line));
                }
                Ok(_) => break,
                Err(_) => {
                    self.stamp = None;
                    return true;
                }
            }
        }
        self.created = created;
        self.stamp = stamp;
        true
    }
}
